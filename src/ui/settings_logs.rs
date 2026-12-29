use crate::backup::{self, DetectedBackupKind};
use crate::state::{AutoSelectPolicy, CollisionStrategy, RunOutcome};
use crate::ui::ops::spawn_store_update;
use crate::ui::theme::{
    card, error_callout, outcome_pill, progress_bar, status_pill, Palette, MONO_FONT,
};
use crate::ui::{LogFilter, MegaManagerApp, ToastKind, UiEvent, UpdateUiState};
use crate::updater;
use std::sync::Arc;
use chrono::Local;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, IconName, Sizable as _, StyledExt as _};

impl MegaManagerApp {
    pub fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = &self.state.settings;
        let edits_locked = self.state_load_error.is_some();

        div()
            .v_flex()
            .gap(px(18.0))
            .child(
                div()
                    .v_flex()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Palette::ink_primary())
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(Palette::ink_secondary())
                            .child("Configure download location, account selection rules, startup behavior, and runtime diagnostics."),
                    ),
            )
            // Downloads & Transfer Behavior
            .child(
                card()
                    .v_flex()
                    .gap(px(14.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::ink_primary())
                            .child("Transfers & Downloads"),
                    )
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(200.0))
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Default Download Folder"),
                                    )
                                    .child({
                                        let dl_tip =
                                            SharedString::from(settings.default_download_dir.clone());
                                        div()
                                            .id("set-dl-path")
                                            .w_full()
                                            .h_flex()
                                            .tooltip(move |window, cx| {
                                                Tooltip::new(dl_tip.clone()).build(window, cx)
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_family(MONO_FONT)
                                                    .text_color(Palette::ink_secondary())
                                                    .child(settings.default_download_dir.clone()),
                                            )
                                    }),
                            )
                            .child(
                                Button::new("set-pick-dl")
                                    .small()
                                    .icon(IconName::FolderOpen)
                                    .label("Choose Folder…")
                                    .disabled(edits_locked)
                                    .on_click(cx.listener(|app, _, _, _| {
                                        if app.state_load_error.is_some() {
                                            return;
                                        }
                                        let store = app.store.clone();
                                        let tx = app.event_tx.clone();
                                        app.rt.spawn(async move {
                                            if let Some(dir) = rfd::AsyncFileDialog::new()
                                                .set_title("Select Default Download Directory")
                                                .pick_folder()
                                                .await
                                            {
                                                let path_str =
                                                    dir.path().to_string_lossy().into_owned();
                                                let saved_path = path_str.clone();
                                                if spawn_store_update(&store, &tx, move |s| {
                                                    s.settings.default_download_dir = saved_path;
                                                    Ok(())
                                                })
                                                .await
                                                .is_some()
                                                {
                                                    let _ = tx.send(UiEvent::ToastSuccess(
                                                        format!("Download folder set to {path_str}"),
                                                    ));
                                                }
                                            }
                                        });
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_primary())
                                    .child("File Collision Strategy"),
                            )
                            .child(
                                div().h_flex().flex_wrap().gap(px(6.0)).children(
                                    [
                                        CollisionStrategy::Rename,
                                        CollisionStrategy::Replace,
                                        CollisionStrategy::Skip,
                                    ]
                                    .into_iter()
                                    .map(|st| {
                                        let active = settings.collision_strategy == st;
                                        Button::new(SharedString::from(format!(
                                            "set-col-{}",
                                            st.label()
                                        )))
                                        .xsmall()
                                        .when(active, |b| b.primary())
                                        .disabled(edits_locked)
                                        .label(st.label())
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            app.update_collision_strategy(st, window, cx);
                                        }))
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_primary())
                                    .child("Auto-Select Account Policy"),
                            )
                            .child(
                                div().h_flex().flex_wrap().gap(px(6.0)).children(
                                    [
                                        AutoSelectPolicy::MostFreeSpace,
                                        AutoSelectPolicy::LeastUsedPercent,
                                        AutoSelectPolicy::FirstEnabled,
                                    ]
                                    .into_iter()
                                    .map(|pol| {
                                        let active = settings.auto_account_policy == pol;
                                        Button::new(SharedString::from(format!(
                                            "set-pol-{}",
                                            pol.label()
                                        )))
                                        .xsmall()
                                        .when(active, |b| b.primary())
                                        .disabled(edits_locked)
                                        .label(pol.label())
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            app.update_auto_policy(pol, window, cx);
                                        }))
                                    }),
                                ),
                            ),
                    ),
            )
            // Windows Integration
            .child(
                card()
                    .v_flex()
                    .gap(px(14.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::ink_primary())
                            .child("System & Startup"),
                    )
                    .child({
                        let startup_checked = settings.start_with_windows;
                        div()
                            .id("set-startup-row")
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .py(px(2.0))
                            .when(!edits_locked, |el| {
                                el.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |app, _, window, cx| {
                                        app.update_settings_start_with_windows(
                                            !startup_checked,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Start with Windows"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child("Launch MEGA Pulse automatically when you sign in to Windows."),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().child(
                                    Switch::new("set-startup-sw")
                                        .checked(startup_checked)
                                        .disabled(edits_locked)
                                        .on_click(cx.listener(|app, checked, window, cx| {
                                            app.update_settings_start_with_windows(
                                                *checked, window, cx,
                                            );
                                        })),
                                ),
                            )
                    })
                    .child({
                        let close_tray_checked = settings.close_to_tray;
                        div()
                            .id("set-close-tray-row")
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .py(px(2.0))
                            .when(!edits_locked, |el| {
                                el.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |app, _, window, cx| {
                                        app.update_settings_close_to_tray(
                                            !close_tray_checked,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Close to System Tray"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child("Keep a MEGA Pulse icon in the system tray and hide to tray instead of quitting when closing the window."),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().child(
                                    Switch::new("set-close-tray-sw")
                                        .checked(close_tray_checked)
                                        .disabled(edits_locked)
                                        .on_click(cx.listener(|app, checked, window, cx| {
                                            app.update_settings_close_to_tray(
                                                *checked, window, cx,
                                            );
                                        })),
                                ),
                            )
                    })
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Auto-Refresh All Due Accounts (Windows Task Scheduler)"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child(if self.win_task_busy {
                                                "Checking Windows Task Scheduler status…".to_string()
                                            } else if self.win_task_status.is_installed
                                                && !self.win_task_status.is_enabled
                                            {
                                                "Paused in Windows Task Scheduler — toggle on to re-enable."
                                                    .to_string()
                                            } else if self.win_task_status.exe_path_mismatch {
                                                "Scheduled task points to an older .exe path — toggle on to update."
                                                    .to_string()
                                            } else if self.win_task_status.is_installed {
                                                match self.win_task_status.next_run.as_deref() {
                                                    Some(next) => format!(
                                                        "Scheduled: {} · Next run: {next}",
                                                        self.win_task_cadence.label()
                                                    ),
                                                    None => format!(
                                                        "Scheduled: {}",
                                                        self.win_task_cadence.label()
                                                    ),
                                                }
                                            } else {
                                                "Automatically refresh due accounts in the background even when MEGA Pulse is closed (battery-safe, catches up missed runs).".to_string()
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(self.win_task_busy, |el| el.child(Spinner::new().xsmall()))
                                    .child(
                                        Switch::new("set-win-task-sw")
                                            .checked(self.win_task_status.is_healthy())
                                            .disabled(self.win_task_busy)
                                            .on_click(cx.listener(|app, checked, _, cx| {
                                                app.toggle_windows_scheduled_task(*checked, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
            // Backup & Migration (Encrypted Vault / Config-Only Export & Import)
            .child(
                card()
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(220.0))
                                    .v_flex()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child("Backup & Migration"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child("Move accounts between PCs using a passphrase-encrypted .megapulse vault (Argon2id + AES-256-GCM) or a password-free config JSON."),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        Button::new("set-export-vault")
                                            .small()
                                            .icon(IconName::ArrowUp)
                                            .label("Export…")
                                            .loading(self.backup_busy)
                                            .disabled(
                                                self.state.accounts.is_empty()
                                                    || edits_locked
                                                    || self.backup_busy,
                                            )
                                            .on_click(cx.listener(|app, _, window, cx| {
                                                app.open_export_backup_dialog(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("set-import-vault")
                                            .small()
                                            .icon(IconName::ArrowDown)
                                            .label("Import…")
                                            .loading(self.backup_busy)
                                            .disabled(
                                                edits_locked || self.is_busy || self.backup_busy,
                                            )
                                            .on_click(cx.listener(|app, _, _, _| {
                                                let store = app.store.clone();
                                                let secrets = Arc::clone(&app.secrets);
                                                let tx = app.event_tx.clone();
                                                app.rt.spawn(async move {
                                                    let Some(handle) = rfd::AsyncFileDialog::new()
                                                        .set_title("Import MEGA Pulse Vault or Config")
                                                        .add_filter(
                                                            "MEGA Pulse Backup",
                                                            &["megapulse", "json"],
                                                        )
                                                        .pick_file()
                                                        .await
                                                    else {
                                                        return;
                                                    };
                                                    let path = handle.path().to_path_buf();
                                                    let path_inspect = path.clone();
                                                    match tokio::task::spawn_blocking(move || {
                                                        backup::inspect_backup_file(&path_inspect)
                                                    })
                                                    .await
                                                    {
                                                        Ok(Ok(DetectedBackupKind::EncryptedVault)) => {
                                                            let _ = tx.send(
                                                                UiEvent::PromptImportPassphrase {
                                                                    path,
                                                                    error: None,
                                                                },
                                                            );
                                                        }
                                                        Ok(Ok(DetectedBackupKind::ConfigOnly)) => {
                                                            let _ = tx.send(UiEvent::BackupBusy(true));
                                                            let res = tokio::task::spawn_blocking(
                                                                move || {
                                                                    backup::import_backup_file(
                                                                        &path,
                                                                        None,
                                                                        &store,
                                                                        secrets.as_ref(),
                                                                    )
                                                                },
                                                            )
                                                            .await;
                                                            let _ = tx.send(UiEvent::BackupBusy(false));
                                                            match res {
                                                                Ok(Ok((fresh, summary))) => {
                                                                    let _ = tx.send(
                                                                        UiEvent::StateUpdated(fresh),
                                                                    );
                                                                    let _ = tx.send(UiEvent::ToastSuccess(format!(
                                                                        "Imported {} account(s) ({} skipped). Edit imported accounts to add passwords.",
                                                                        summary.imported_accounts,
                                                                        summary.skipped_existing
                                                                    )));
                                                                }
                                                                Ok(Err(err)) => {
                                                                    let _ = tx.send(
                                                                        UiEvent::ToastError(
                                                                            err.to_string(),
                                                                        ),
                                                                    );
                                                                }
                                                                Err(err) => {
                                                                    let _ = tx.send(
                                                                        UiEvent::ToastError(
                                                                            format!(
                                                                                "Import failed: {err}"
                                                                            ),
                                                                        ),
                                                                    );
                                                                }
                                                            }
                                                        }
                                                        Ok(Err(err)) => {
                                                            let _ = tx.send(UiEvent::ToastError(
                                                                err.to_string(),
                                                            ));
                                                        }
                                                        Err(err) => {
                                                            let _ = tx.send(UiEvent::ToastError(
                                                                format!("Inspect failed: {err}"),
                                                            ));
                                                        }
                                                    }
                                                });
                                            })),
                                    ),
                            ),
                    ),
            )
            // Software Updates (Serein-style SHA-256 verified zero-UAC self-swap)
            .child(self.render_updates_card(cx))
            // Runtime & Environment Info
            .child(
                card()
                    .v_flex()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::ink_primary())
                            .child("Runtime & Diagnostics Info"),
                    )
                    .child(info_row("Version", env!("CARGO_PKG_VERSION")))
                    .child(info_row(
                        "State File",
                        &self.store.path().display().to_string(),
                    ))
                    .child(info_row("MEGAcmd Client", &self.megacmd_path_display))
                    .child(info_row(
                        "WinFsp Driver",
                        if self.winfsp_installed {
                            "Installed (ready for local MEGA mounts)"
                        } else {
                            "Not installed"
                        },
                    ))
                    .child(info_row(
                        "Credential Vault",
                        "Windows Credential Manager (service: mega-pulse)",
                    )),
            )
    }

    pub fn render_logs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let query_raw = self.log_search.read(cx).value().trim().to_string();
        let query = query_raw.to_ascii_lowercase();
        let has_active_filter = self.log_filter != LogFilter::All || !query.is_empty();

        let filtered: Vec<_> = self
            .state
            .history
            .iter()
            .filter(|entry| {
                let kind_ok = match self.log_filter {
                    LogFilter::All => true,
                    LogFilter::Ok => entry.outcome == RunOutcome::Success,
                    LogFilter::Skipped2Fa => entry.outcome == RunOutcome::Skipped2Fa,
                    LogFilter::Failed => entry.outcome == RunOutcome::Failed,
                };
                let text_ok = query.is_empty()
                    || entry.account_email.to_ascii_lowercase().contains(&query)
                    || entry.message.to_ascii_lowercase().contains(&query);
                kind_ok && text_ok
            })
            .cloned()
            .collect();

        div()
            .v_flex()
            .gap(px(16.0))
            // Header
            .child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(240.0))
                            .v_flex()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(Palette::ink_primary())
                                    .child(format!("Activity Logs ({})", self.state.history.len())),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_secondary())
                                    .child("Sanitized run history — passwords, TOTP secrets, and session tokens are never logged."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .when(self.undo_cleared_history.is_some(), |el| {
                                el.child(
                                    Button::new("logs-undo")
                                        .small()
                                        .icon(IconName::Undo2)
                                        .label("Undo Clear")
                                        .disabled(self.state_load_error.is_some())
                                        .on_click(cx.listener(|app, _, window, cx| {
                                            if let Some(prev) = app.undo_cleared_history.take() {
                                                if app
                                                    .update_state(window, cx, |s| {
                                                        s.history = prev;
                                                        Ok(())
                                                    })
                                                    .is_some()
                                                {
                                                    app.push_toast(
                                                        ToastKind::Success,
                                                        "Activity log restored.",
                                                        cx,
                                                    );
                                                }
                                            }
                                        })),
                                )
                            })
                            .child(
                                Button::new("logs-export")
                                    .small()
                                    .icon(IconName::ExternalLink)
                                    .label("Export Logs…")
                                    .disabled(self.state.history.is_empty())
                                    .on_click(cx.listener(|app, _, _, _| {
                                        let state_snapshot = app.state.clone();
                                        let tx = app.event_tx.clone();
                                        app.rt.spawn(async move {
                                            if let Some(handle) = rfd::AsyncFileDialog::new()
                                                .set_title("Export Sanitized Diagnostic Logs")
                                                .set_file_name("megapulse-logs.log")
                                                .save_file()
                                                .await
                                            {
                                                let path = handle.path().to_path_buf();
                                                let res = tokio::task::spawn_blocking(move || {
                                                    state_snapshot.export_sanitized_logs(&path)
                                                })
                                                .await;
                                                match res {
                                                    Ok(Ok(count)) => {
                                                        let _ = tx.send(UiEvent::ToastSuccess(
                                                            format!(
                                                                "Exported {count} sanitized log entries."
                                                            ),
                                                        ));
                                                    }
                                                    Ok(Err(err)) => {
                                                        let _ = tx.send(UiEvent::ToastError(
                                                            err.to_string(),
                                                        ));
                                                    }
                                                    Err(err) => {
                                                        let _ = tx.send(UiEvent::ToastError(
                                                            format!("Log export failed: {err}"),
                                                        ));
                                                    }
                                                }
                                            }
                                        });
                                    })),
                            )
                            .child(
                                Button::new("logs-clear")
                                    .small()
                                    .ghost()
                                    .text_color(Palette::danger_ink())
                                    .label("Clear Log")
                                    .disabled(
                                        self.state.history.is_empty()
                                            || self.is_busy
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        let snapshot = app.state.history.clone();
                                        if app
                                            .update_state(window, cx, |s| {
                                                s.history.clear();
                                                Ok(())
                                            })
                                            .is_some()
                                        {
                                            app.undo_cleared_history = Some(snapshot);
                                            app.push_toast(
                                                ToastKind::Info,
                                                "Activity log cleared. Click Undo Clear to restore.",
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            )
            // Filter + Search Bar
            .child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div().h_flex().flex_wrap().gap(px(6.0)).children(
                            [
                                (LogFilter::All, "All"),
                                (LogFilter::Ok, "OK"),
                                (LogFilter::Skipped2Fa, "2FA Skip"),
                                (LogFilter::Failed, "Failed"),
                            ]
                            .into_iter()
                            .map(|(f, lbl)| {
                                let active = self.log_filter == f;
                                Button::new(SharedString::from(format!("lf-{lbl}")))
                                    .xsmall()
                                    .when(active, |b| b.primary())
                                    .label(lbl)
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        app.log_filter = f;
                                        cx.notify();
                                    }))
                            }),
                        ),
                    )
                    .child(
                        div()
                            .w(px(240.0))
                            .flex_shrink_0()
                            .child(Input::new(&self.log_search)),
                    ),
            )
            // Log Rows
            .when(filtered.is_empty(), |el| {
                el.child(
                    card()
                        .v_flex()
                        .items_center()
                        .gap(px(10.0))
                        .py(px(28.0))
                        .child(
                            div()
                                .text_sm()
                                .text_color(Palette::ink_muted())
                                .child(if has_active_filter {
                                    "No log entries match the active filter."
                                } else {
                                    "No activity logs recorded yet."
                                }),
                        )
                        .when(has_active_filter, |el| {
                            el.child(
                                Button::new("logs-reset-filters")
                                    .small()
                                    .label("Reset Filters")
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.log_filter = LogFilter::All;
                                        app.log_search.update(cx, |s, cx| {
                                            s.set_value(String::new(), window, cx);
                                        });
                                        cx.notify();
                                    })),
                            )
                        }),
                )
            })
            .children(filtered.into_iter().map(|entry| {
                let ts = entry
                    .timestamp
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string();
                let dur = if entry.duration_ms >= 1000 {
                    format!("{:.1}s", entry.duration_ms as f64 / 1000.0)
                } else {
                    format!("{}ms", entry.duration_ms)
                };

                card()
                    .v_flex()
                    .gap(px(6.0))
                    .p(px(13.0))
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .font_family(MONO_FONT)
                                            .text_color(Palette::ink_muted())
                                            .child(ts),
                                    )
                                    .child(outcome_pill(entry.outcome))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child(entry.account_email),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_family(MONO_FONT)
                                    .text_color(Palette::ink_muted())
                                    .child(dur),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(Palette::ink_secondary())
                            .child(entry.message),
                    )
            }))
    }

    fn render_updates_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let cur_ver = env!("CARGO_PKG_VERSION");
        let is_checking = matches!(self.update_state, UpdateUiState::Checking);
        let avail_for_dl = match &self.update_state {
            UpdateUiState::Available(u) => Some(u.clone()),
            _ => None,
        };
        let staged_for_restart = match &self.update_state {
            UpdateUiState::ReadyToRestart(s) => Some(s.clone()),
            _ => None,
        };

        card()
            .v_flex()
            .gap(px(12.0))
            .child(
                div()
                    .h_flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(220.0))
                            .v_flex()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child("Software Updates"),
                                    )
                                    .child(match &self.update_state {
                                        UpdateUiState::UpToDate => status_pill(
                                            format!("v{cur_ver} · Up to date"),
                                            Palette::fresh_bg(),
                                            Palette::fresh_border(),
                                            Palette::fresh_ink(),
                                        ),
                                        UpdateUiState::Available(u) => status_pill(
                                            format!("v{} Available", u.version),
                                            Palette::info_bg(),
                                            Palette::info_border(),
                                            Palette::info_ink(),
                                        ),
                                        UpdateUiState::ReadyToRestart(s) => status_pill(
                                            format!("v{} Ready", s.version),
                                            Palette::fresh_bg(),
                                            Palette::fresh_border(),
                                            Palette::fresh_ink(),
                                        ),
                                        UpdateUiState::Downloading { version, .. } => status_pill(
                                            format!("Downloading v{version}…"),
                                            Palette::info_bg(),
                                            Palette::info_border(),
                                            Palette::info_ink(),
                                        ),
                                        UpdateUiState::Error(_) => status_pill(
                                            "Update Error",
                                            Palette::danger_bg(),
                                            Palette::danger_border(),
                                            Palette::danger_ink(),
                                        ),
                                        _ => status_pill(
                                            format!("v{cur_ver}"),
                                            Palette::surface_elevated(),
                                            Palette::border_strong(),
                                            Palette::ink_secondary(),
                                        ),
                                    }),
                            )
                            .child(match &self.update_state {
                                UpdateUiState::Downloading { progress, .. } => div()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_xs()
                                    .text_color(Palette::ink_muted())
                                    .when(*progress <= 0.0, |el| el.child(Spinner::new().xsmall()))
                                    .child("Downloading & verifying SHA-256 checksum")
                                    .when(*progress > 0.0, |el| {
                                        el.child(
                                            div()
                                                .font_family(MONO_FONT)
                                                .text_color(Palette::ink_secondary())
                                                .child(format!("({:.0}%)", progress * 100.0)),
                                        )
                                    })
                                    .into_any_element(),
                                other => div()
                                    .text_xs()
                                    .text_color(Palette::ink_muted())
                                    .child(match other {
                                        UpdateUiState::Checking => format!(
                                            "Checking GitHub Releases ({})…",
                                            updater::GITHUB_REPO
                                        ),
                                        UpdateUiState::Available(u) => format!(
                                            "MEGA Pulse v{} is ready to download and verify via SHA-256.",
                                            u.version
                                        ),
                                        UpdateUiState::ReadyToRestart(s) => format!(
                                            "MEGA Pulse v{} verified. Click Restart & Install now, or quit MEGA Pulse to install automatically.",
                                            s.version
                                        ),
                                        UpdateUiState::Error(_) => format!(
                                            "Update check or verification against {} did not complete.",
                                            updater::GITHUB_REPO
                                        ),
                                        _ => format!(
                                            "Checks {} over HTTPS with mandatory SHA-256 checksum verification.",
                                            updater::GITHUB_REPO
                                        ),
                                    })
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .when_some(avail_for_dl, |el, avail| {
                                el.child(
                                    Button::new("upd-download")
                                        .small()
                                        .primary()
                                        .icon(IconName::ArrowDown)
                                        .label(format!("Download v{}", avail.version))
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.start_update_download(avail.clone(), true, cx);
                                        })),
                                )
                            })
                            .when_some(staged_for_restart, |el, staged| {
                                let restarting = self.update_restarting;
                                el.child(
                                    Button::new("upd-restart")
                                        .small()
                                        .primary()
                                        .loading(restarting)
                                        .disabled(self.is_busy || restarting)
                                        .label(if restarting {
                                            "Preparing Restart…".to_string()
                                        } else {
                                            format!("Restart & Install v{}", staged.version)
                                        })
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            let staged = staged.clone();
                                            app.guard_session_switch(
                                                "Unmount & Restart",
                                                move |app, _window, cx| {
                                                    if app.update_restarting {
                                                        return;
                                                    }
                                                    app.update_restarting = true;
                                                    let tx = app.event_tx.clone();
                                                    let staged = staged.clone();
                                                    app.rt.spawn(async move {
                                                        let res = tokio::task::spawn_blocking(
                                                            move || {
                                                                updater::launch_swap_helper(
                                                                    &staged, true,
                                                                )
                                                                .map_err(|e| e.to_string())
                                                            },
                                                        )
                                                        .await
                                                        .unwrap_or_else(|e| {
                                                            Err(format!(
                                                                "Update helper task failed: {e}"
                                                            ))
                                                        });
                                                        let _ = tx.send(
                                                            UiEvent::UpdateSwapPrepared {
                                                                relaunch: true,
                                                                result: res,
                                                            },
                                                        );
                                                    });
                                                    cx.notify();
                                                },
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .child(
                                Button::new("upd-check")
                                    .small()
                                    .loading(is_checking)
                                    .disabled(
                                        is_checking
                                            || self.update_restarting
                                            || matches!(
                                                self.update_state,
                                                UpdateUiState::Downloading { .. }
                                                    | UpdateUiState::ReadyToRestart(_)
                                            ),
                                    )
                                    .label(if is_checking {
                                        "Checking…"
                                    } else {
                                        "Check for Updates"
                                    })
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.update_state = UpdateUiState::Checking;
                                        let tx = app.event_tx.clone();
                                        app.rt.spawn(async move {
                                            let res = updater::check_for_updates()
                                                .await
                                                .map_err(|e| e.to_string());
                                            let _ = tx.send(UiEvent::UpdateCheckFinished {
                                                manual: true,
                                                result: res,
                                            });
                                        });
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .when_some(
                match &self.update_state {
                    UpdateUiState::Error(err) => Some(err.clone()),
                    _ => None,
                },
                |el, err| {
                    el.child(error_callout(format!(
                        "{err} Click Check for Updates to retry."
                    )))
                },
            )
            .when_some(
                match &self.update_state {
                    UpdateUiState::Downloading { progress, .. } => Some(*progress),
                    _ => None,
                },
                |el, progress| el.child(progress_bar(progress, Palette::accent(), 6.0)),
            )
            .child({
                let edits_locked = self.state_load_error.is_some();
                let check_auto = self.state.settings.check_updates_automatically;
                let auto_dl = self.state.settings.auto_download_updates;
                let auto_dl_disabled = edits_locked || !check_auto;
                div()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(Palette::border())
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("set-check-upd-row")
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .py(px(2.0))
                            .when(!edits_locked, |el| {
                                el.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |app, _, window, cx| {
                                        app.update_settings_check_updates(
                                            !check_auto,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Check for Updates Automatically"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child("Check GitHub Releases at startup and periodically in the background."),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().child(
                                    Switch::new("set-check-upd-sw")
                                        .checked(check_auto)
                                        .disabled(edits_locked)
                                        .on_click(cx.listener(|app, checked, window, cx| {
                                            app.update_settings_check_updates(
                                                *checked, window, cx,
                                            );
                                        })),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("set-auto-upd-row")
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(12.0))
                            .py(px(2.0))
                            .when(!auto_dl_disabled, |el| {
                                el.cursor_pointer().on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |app, _, window, cx| {
                                        app.update_settings_auto_download_updates(
                                            !auto_dl,
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                            })
                            .when(auto_dl_disabled, |el| el.opacity(0.55))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Auto-Update"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child(if check_auto {
                                                "Download and SHA-256 verify updates in the background. Click Restart & Install anytime, or quit to apply automatically."
                                            } else {
                                                "Enable automatic update checks above to download updates in the background."
                                            }),
                                    ),
                            )
                            .child(
                                div().flex_shrink_0().child(
                                    Switch::new("set-auto-upd-sw")
                                        .checked(auto_dl)
                                        .disabled(auto_dl_disabled)
                                        .on_click(cx.listener(|app, checked, window, cx| {
                                            app.update_settings_auto_download_updates(
                                                *checked, window, cx,
                                            );
                                        })),
                                ),
                            ),
                    )
            })
    }
}

fn info_row(label: &'static str, value: &str) -> Stateful<Div> {
    let tip = SharedString::from(value.to_string());
    div()
        .id(SharedString::from(format!("diag-{label}")))
        .h_flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .py(px(4.0))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(Palette::ink_muted())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_flex()
                .justify_end()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .font_family(MONO_FONT)
                        .text_color(Palette::ink_secondary())
                        .child(value.to_string()),
                ),
        )
}
