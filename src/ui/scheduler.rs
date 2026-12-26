use crate::state::{format_relative_age, JobActionType, ScheduledJob};
use crate::task_scheduler::{self, TaskCadence};
use crate::ui::theme::{card, status_pill, Palette, MONO_FONT};
use crate::ui::{MegaManagerApp, UiEvent};
use chrono::{Local, Utc};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, IconName, Sizable as _, StyledExt as _, WindowExt as _};

impl MegaManagerApp {
    pub fn render_scheduler(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let selected_acc_id = self
            .new_job_account_id
            .or_else(|| self.state.accounts.first().map(|a| a.id));

        let schtasks_cmd = task_scheduler::build_manual_command(self.win_task_cadence);
        let schtasks_copy = schtasks_cmd.clone();
        let win_task_installed = self.win_task_status.is_installed;
        let win_task_healthy = self.win_task_status.is_healthy();
        let win_task_disabled_ext = win_task_installed && !self.win_task_status.is_enabled;
        let win_task_path_stale = win_task_installed && self.win_task_status.exe_path_mismatch;
        let win_task_next = self.win_task_status.next_run.clone();

        div()
            .v_flex()
            .gap(px(18.0))
            // Header
            .child(
                div()
                    .v_flex()
                    .gap(px(3.0))
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(Palette::ink_primary())
                            .child("Scheduler"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(Palette::ink_secondary())
                            .child("Automate keepalive heartbeats, quota checks, and health checks while MEGA Pulse is open, or schedule headless CLI runs via Windows Task Scheduler."),
                    ),
            )
            // 1-Click Windows Task Scheduler Card (Refresh All Due Accounts)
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
                                                    .child("Windows Task Scheduler (Auto-Refresh All Due Accounts)"),
                                            )
                                            .child(if self.win_task_busy {
                                                status_pill(
                                                    "Updating…",
                                                    Palette::info_bg(),
                                                    Palette::info_border(),
                                                    Palette::info_ink(),
                                                )
                                            } else if win_task_disabled_ext {
                                                status_pill(
                                                    "Paused in Windows",
                                                    Palette::due_bg(),
                                                    Palette::due_border(),
                                                    Palette::due_ink(),
                                                )
                                            } else if win_task_path_stale {
                                                status_pill(
                                                    "Path Outdated",
                                                    Palette::due_bg(),
                                                    Palette::due_border(),
                                                    Palette::due_ink(),
                                                )
                                            } else if win_task_installed {
                                                status_pill(
                                                    "Enabled",
                                                    Palette::fresh_bg(),
                                                    Palette::fresh_border(),
                                                    Palette::fresh_ink(),
                                                )
                                            } else {
                                                status_pill(
                                                    "Not Scheduled",
                                                    Palette::surface_elevated(),
                                                    Palette::border_strong(),
                                                    Palette::ink_muted(),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_secondary())
                                            .child(if win_task_disabled_ext {
                                                "Task exists in Windows Task Scheduler but is disabled. Click Repair Task to re-enable it.".to_string()
                                            } else if win_task_path_stale {
                                                "Executable was moved since this task was created. Click Update Path to point Windows Task Scheduler to this app.".to_string()
                                            } else {
                                                match win_task_next {
                                                    Some(next) if win_task_installed => format!(
                                                        "Runs on battery, catches up missed runs, and waits for network · Next run: {next}"
                                                    ),
                                                    _ => "One-click background task (battery-safe, catches up missed runs on wake, waits for network) running --run-all --only-due.".to_string(),
                                                }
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
                                    .when(win_task_disabled_ext || win_task_path_stale, |el| {
                                        el.child(
                                            Button::new("sch-win-repair")
                                                .small()
                                                .primary()
                                                .label(if win_task_path_stale {
                                                    "Update Path"
                                                } else {
                                                    "Repair Task"
                                                })
                                                .disabled(self.win_task_busy)
                                                .on_click(cx.listener(|app, _, _, cx| {
                                                    app.toggle_windows_scheduled_task(true, cx);
                                                })),
                                        )
                                    })
                                    .when(win_task_healthy, |el| {
                                        el.child(
                                            Button::new("sch-win-test-run")
                                                .small()
                                                .ghost()
                                                .label("Run Task Now")
                                                .disabled(self.win_task_busy)
                                                .on_click(cx.listener(|app, _, _, cx| {
                                                    app.trigger_windows_scheduled_task_now(cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Switch::new("sch-win-task-sw")
                                            .checked(win_task_healthy)
                                            .disabled(self.win_task_busy)
                                            .on_click(cx.listener(|app, checked, _, cx| {
                                                app.toggle_windows_scheduled_task(*checked, cx);
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .w(px(72.0))
                                            .child("Schedule:"),
                                    )
                                    .children(TaskCadence::all().into_iter().map(|cad| {
                                        let active = self.win_task_cadence == cad;
                                        Button::new(SharedString::from(format!(
                                            "sch-win-cad-{}",
                                            cad.short_label()
                                        )))
                                        .xsmall()
                                        .when(active, |b| b.primary())
                                        .disabled(self.win_task_busy)
                                        .label(cad.label())
                                        .on_click(cx.listener(move |app, _, _, cx| {
                                            app.set_windows_task_cadence(cad, cx);
                                        }))
                                    })),
                            )
                            .child(
                                Button::new("sch-copy-cmd")
                                    .small()
                                    .ghost()
                                    .icon(IconName::Copy)
                                    .label("Copy CMD Command")
                                    .on_click(cx.listener(move |_, _, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            schtasks_copy.clone(),
                                        ));
                                        window.push_notification(
                                            Notification::success(
                                                "Copied Command Prompt schtasks command to clipboard.",
                                            ),
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(Palette::surface_elevated())
                            .border_1()
                            .border_color(Palette::border())
                            .overflow_x_scrollbar()
                            .child(
                                div()
                                    .text_xs()
                                    .font_family(MONO_FONT)
                                    .text_color(Palette::ink_secondary())
                                    .child(schtasks_cmd),
                            ),
                    ),
            )
            // Create Scheduled Job Card
            .child(
                card()
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(Palette::ink_primary())
                            .child("New Scheduled Job"),
                    )
                    // Account picker chips
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(Palette::ink_muted())
                                    .w(px(72.0))
                                    .child("Account:"),
                            )
                            .when(self.state.accounts.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(Palette::ink_muted())
                                        .child("Add an account first"),
                                )
                            })
                            .children(self.state.accounts.iter().map(|acc| {
                                let id = acc.id;
                                let active = selected_acc_id == Some(id);
                                Button::new(SharedString::from(format!("sch-acc-{id}")))
                                    .xsmall()
                                    .when(active, |b| b.primary())
                                    .label(acc.display_name().to_string())
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        app.new_job_account_id = Some(id);
                                        cx.notify();
                                    }))
                            })),
                    )
                    // Action type chips
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(Palette::ink_muted())
                                    .w(px(72.0))
                                    .child("Action:"),
                            )
                            .children(
                                [
                                    JobActionType::TouchMaintenanceFile,
                                    JobActionType::RefreshQuota,
                                    JobActionType::HealthCheck,
                                ]
                                .into_iter()
                                .map(|act| {
                                    let active = self.new_job_action == act;
                                    Button::new(SharedString::from(format!(
                                        "sch-act-{}",
                                        act.label()
                                    )))
                                    .xsmall()
                                    .when(active, |b| b.primary())
                                    .label(act.label())
                                    .on_click(cx.listener(move |app, _, _, cx| {
                                        app.new_job_action = act;
                                        cx.notify();
                                    }))
                                }),
                            ),
                    )
                    // Interval chips + Add button
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .w(px(72.0))
                                            .child("Interval:"),
                                    )
                                    .children(
                                        [
                                            (24u32, "Daily (24h)"),
                                            (168u32, "Weekly (7d)"),
                                            (336u32, "Every 14d"),
                                            (720u32, "Monthly (30d)"),
                                        ]
                                        .into_iter()
                                        .map(|(hrs, lbl)| {
                                            let active = self.new_job_interval_hours == hrs;
                                            Button::new(SharedString::from(format!(
                                                "sch-int-{hrs}"
                                            )))
                                            .xsmall()
                                            .when(active, |b| b.primary())
                                            .label(lbl)
                                            .on_click(cx.listener(move |app, _, _, cx| {
                                                app.new_job_interval_hours = hrs;
                                                cx.notify();
                                            }))
                                        }),
                                    ),
                            )
                            .child(
                                Button::new("sch-create")
                                    .primary()
                                    .small()
                                    .icon(IconName::Plus)
                                    .label("Add Job")
                                    .disabled(
                                        selected_acc_id.is_none()
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let Some(acc_id) = selected_acc_id else {
                                            return;
                                        };
                                        let acc_name = app
                                            .state
                                            .find_account(acc_id)
                                            .map(|a| a.display_name().to_string())
                                            .unwrap_or_else(|| "Account".to_string());
                                        let name =
                                            format!("{acc_name} — {}", app.new_job_action.label());
                                        let job = ScheduledJob::new(
                                            acc_id,
                                            name,
                                            app.new_job_interval_hours,
                                            app.new_job_action,
                                        );
                                        if app
                                            .update_state(window, cx, |s| {
                                                s.jobs.push(job);
                                                Ok(())
                                            })
                                            .is_some()
                                        {
                                            window.push_notification(
                                                Notification::success("Scheduled job added."),
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            )
            // Jobs List
            .when(self.state.jobs.is_empty(), |el| {
                el.child(
                    card()
                        .text_sm()
                        .text_color(Palette::ink_muted())
                        .child("No scheduled jobs configured yet."),
                )
            })
            .children(self.state.jobs.iter().map(|job| {
                let job_id = job.id;
                let job_run = job.clone();
                let job_dry = job.clone();
                let job_del = job.clone();
                let acc_label = self
                    .state
                    .find_account(job.account_id)
                    .map(|a| format!("{} ({})", a.display_name(), a.email))
                    .unwrap_or_else(|| "Removed account".to_string());
                let next_text = job
                    .next_run_at
                    .map(|t| t.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_else(|| "—".to_string());

                card()
                    .v_flex()
                    .gap(px(10.0))
                    .p(px(15.0))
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
                                    .min_w(px(200.0))
                                    .v_flex()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .truncate()
                                            .child(job.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_secondary())
                                            .truncate()
                                            .child(format!(
                                                "{acc_label} · {} · Next: {next_text} · Last: {}",
                                                job.interval_label(),
                                                format_relative_age(job.last_run_at, now)
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(status_pill(
                                        job.action.label(),
                                        Palette::surface_elevated(),
                                        Palette::border_strong(),
                                        Palette::ink_secondary(),
                                    ))
                                    .child(
                                        Switch::new(SharedString::from(format!(
                                            "job-en-{job_id}"
                                        )))
                                        .checked(job.is_enabled)
                                        .disabled(self.state_load_error.is_some())
                                        .on_click(cx.listener(move |app, checked, window, cx| {
                                            app.update_state(window, cx, |s| {
                                                if let Some(j) =
                                                    s.jobs.iter_mut().find(|x| x.id == job_id)
                                                {
                                                    j.is_enabled = *checked;
                                                }
                                                Ok(())
                                            });
                                        })),
                                    ),
                            ),
                    )
                    .when_some(job.last_summary.clone(), |el, summary| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(Palette::ink_muted())
                                .child(format!("Last result: {summary}")),
                        )
                    })
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                Button::new(SharedString::from(format!("job-dry-{job_id}")))
                                    .ghost()
                                    .small()
                                    .label("Dry Run")
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let acc = app.state.find_account(job_dry.account_id);
                                        let target = acc
                                            .map(|a| {
                                                format!(
                                                    "{} (folder /{})",
                                                    a.email,
                                                    a.effective_folder()
                                                )
                                            })
                                            .unwrap_or_else(|| "missing account".to_string());
                                        window.push_notification(
                                            Notification::info(format!(
                                                "Dry run: would execute '{}' on {target} via MEGAcmd.",
                                                job_dry.action.label()
                                            )),
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("job-run-{job_id}")))
                                    .small()
                                    .label("Run Now")
                                    .disabled(self.is_busy || self.state_load_error.is_some())
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.run_scheduled_job_now(job_run.clone(), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("job-del-{job_id}")))
                                    .small()
                                    .ghost()
                                    .text_color(Palette::danger_ink())
                                    .label("Delete")
                                    .disabled(self.state_load_error.is_some())
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.open_delete_job_dialog(job_del.clone(), window, cx);
                                    })),
                            ),
                    )
            }))
    }

    pub fn toggle_windows_scheduled_task(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.apply_windows_scheduled_task(enabled, self.win_task_cadence, cx);
    }

    pub fn trigger_windows_scheduled_task_now(&mut self, cx: &mut Context<Self>) {
        if self.win_task_busy {
            return;
        }
        self.win_task_busy = true;
        self.win_task_seq = self.win_task_seq.wrapping_add(1);
        let seq = self.win_task_seq;
        let tx = self.event_tx.clone();
        self.rt.spawn(async move {
            match task_scheduler::run_scheduled_task_now().await {
                Ok(()) => {
                    let status = task_scheduler::query_scheduled_task().await;
                    let _ = tx.send(UiEvent::WinTaskFinished {
                        seq,
                        status: Some(status),
                        applied_cadence: None,
                    });
                    let _ = tx.send(UiEvent::ToastSuccess(
                        "Triggered Windows scheduled task. Check Activity Logs in a moment for results."
                            .to_string(),
                    ));
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::WinTaskFinished {
                        seq,
                        status: None,
                        applied_cadence: None,
                    });
                    let _ = tx.send(UiEvent::ToastError(err.to_string()));
                }
            }
        });
        cx.notify();
    }

    pub fn set_windows_task_cadence(&mut self, cadence: TaskCadence, cx: &mut Context<Self>) {
        if self.win_task_busy || self.win_task_cadence == cadence {
            return;
        }
        if self.win_task_status.is_installed {
            // Do not eagerly mutate `self.win_task_cadence`; commit only if schtasks succeeds.
            self.apply_windows_scheduled_task(true, cadence, cx);
        } else {
            self.win_task_cadence = cadence;
            cx.notify();
        }
    }

    fn apply_windows_scheduled_task(
        &mut self,
        enabled: bool,
        cadence: TaskCadence,
        cx: &mut Context<Self>,
    ) {
        if self.win_task_busy {
            return;
        }
        self.win_task_busy = true;
        self.win_task_seq = self.win_task_seq.wrapping_add(1);
        let seq = self.win_task_seq;
        let tx = self.event_tx.clone();

        self.rt.spawn(async move {
            let op_res = if enabled {
                task_scheduler::enable_scheduled_task(cadence).await
            } else {
                task_scheduler::disable_scheduled_task().await
            };

            match op_res {
                Ok(()) => {
                    let mut status = task_scheduler::query_scheduled_task().await;
                    if enabled && !status.is_installed {
                        status.is_installed = true;
                        status.is_enabled = true;
                        status.exe_path_mismatch = false;
                        status.cadence = Some(cadence);
                    }
                    let _ = tx.send(UiEvent::WinTaskFinished {
                        seq,
                        status: Some(status),
                        applied_cadence: Some(cadence),
                    });
                    let msg = if enabled {
                        format!(
                            "Windows Task Scheduler enabled ({}). Runs --run-all --only-due automatically.",
                            cadence.label()
                        )
                    } else {
                        "Removed automatic keepalive task from Windows Task Scheduler.".to_string()
                    };
                    let _ = tx.send(UiEvent::ToastSuccess(msg));
                }
                Err(err) => {
                    let _ = tx.send(UiEvent::WinTaskFinished {
                        seq,
                        status: None,
                        applied_cadence: None,
                    });
                    let _ = tx.send(UiEvent::ToastError(err.to_string()));
                }
            }
        });
        cx.notify();
    }
}
