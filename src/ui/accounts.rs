use crate::state::format_relative_age;
use crate::ui::theme::{
    card, error_callout, freshness_pill, progress_bar, status_pill, Palette, MONO_FONT,
};
use crate::ui::{MegaManagerApp, ToastKind};
use chrono::Utc;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, IconName, Sizable as _, StyledExt as _};

impl MegaManagerApp {
    pub fn render_accounts(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let total = self.state.accounts.len();
        let all_enabled: Vec<_> = self
            .state
            .accounts
            .iter()
            .filter(|a| a.is_enabled)
            .cloned()
            .collect();

        div()
            .v_flex()
            .gap(px(18.0))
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
                                    .child("Accounts"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_secondary())
                                    .child("Reorder accounts with ↑ / ↓, toggle active status, test quota, or launch Files."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                Button::new("acc-autoselect")
                                    .label("Auto-Select Best")
                                    .disabled(self.state.accounts.is_empty())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        if let Some(best) = app.state.auto_select_account().cloned()
                                        {
                                            app.push_toast(
                                                ToastKind::Info,
                                                format!(
                                                    "Selected {} ({}) via {}",
                                                    best.display_name(),
                                                    best.quota_summary(),
                                                    app.state.settings.auto_account_policy.label()
                                                ),
                                                cx,
                                            );
                                            app.open_files_for_account(best.id, window, cx);
                                        } else {
                                            app.push_toast(
                                                ToastKind::Warning,
                                                "No enabled accounts found.",
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                Button::new("acc-add")
                                    .icon(IconName::Plus)
                                    .label("Add Account")
                                    .disabled(self.is_busy || self.state_load_error.is_some())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.open_account_dialog(None, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("acc-refresh-all")
                                    .primary()
                                    .loading(self.is_busy)
                                    .label(if self.is_busy {
                                        "Refreshing…"
                                    } else {
                                        "Refresh All"
                                    })
                                    .disabled(
                                        self.is_busy
                                            || all_enabled.is_empty()
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.start_refresh_targets(all_enabled.clone(), window, cx);
                                    })),
                            ),
                    ),
            )
            // Empty state
            .when(self.state.accounts.is_empty(), |el| {
                el.child(
                    card()
                        .v_flex()
                        .items_center()
                        .gap(px(12.0))
                        .py(px(40.0))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Palette::ink_primary())
                                .child("No MEGA accounts configured yet"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(Palette::ink_secondary())
                                .child("Passwords and TOTP secrets stay inside Windows Credential Manager."),
                        )
                        .child(
                            Button::new("acc-empty-add")
                                .primary()
                                .icon(IconName::Plus)
                                .label("Add Your First Account")
                                .disabled(self.is_busy || self.state_load_error.is_some())
                                .on_click(cx.listener(|app, _, window, cx| {
                                    app.open_account_dialog(None, window, cx);
                                })),
                        ),
                )
            })
            // Reorderable Account Cards
            .children(self.state.accounts.iter().enumerate().map(|(idx, acc)| {
                let id = acc.id;
                let acc_clone = acc.clone();
                let acc_for_edit = acc.clone();
                let acc_for_del = acc.clone();
                let acc_for_quota = acc.clone();
                let live_step = self.active_steps.get(&id).cloned();
                let is_active_session = self.active_session_account == Some(id);
                let freshness = acc.freshness(now);
                let quota_color = if acc.quota_ratio() > 0.92 {
                    Palette::danger_ink()
                } else if acc.quota_ratio() > 0.80 {
                    Palette::due_ink()
                } else {
                    Palette::info_ink()
                };
                let show_email_sub = !acc.label.trim().is_empty()
                    && !acc.label.trim().eq_ignore_ascii_case(acc.email.trim());

                card()
                    .v_flex()
                    .gap(px(14.0))
                    .when(!acc.is_enabled, |c| c.opacity(0.68))
                    .when(live_step.is_some(), |c| c.border_color(Palette::info_border()))
                    // Row 1: Reorder handle + Identity + Status Pills + Enable Switch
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
                                    .min_w(px(220.0))
                                    .h_flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    // Up / Down Reorder Buttons
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .v_flex()
                                            .gap(px(2.0))
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "acc-up-{id}"
                                                )))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ChevronUp)
                                                .tooltip("Move account up")
                                                .disabled(
                                                    idx == 0
                                                        || self.is_busy
                                                        || self.state_load_error.is_some(),
                                                )
                                                .on_click(cx.listener(move |app, _, window, cx| {
                                                    app.move_account_order(id, -1, window, cx);
                                                })),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "acc-down-{id}"
                                                )))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::ChevronDown)
                                                .tooltip("Move account down")
                                                .disabled(
                                                    idx + 1 >= total
                                                        || self.is_busy
                                                        || self.state_load_error.is_some(),
                                                )
                                                .on_click(cx.listener(move |app, _, window, cx| {
                                                    app.move_account_order(id, 1, window, cx);
                                                })),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .v_flex()
                                            .gap(px(3.0))
                                            .child(
                                                div()
                                                    .h_flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_base()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(Palette::ink_primary())
                                                            .child(acc.display_name().to_string()),
                                                    )
                                                    .when(acc.has_totp_secret, |el| {
                                                        el.child(status_pill(
                                                            "2FA Auto",
                                                            Palette::surface_elevated(),
                                                            Palette::border_strong(),
                                                            Palette::ink_secondary(),
                                                        ))
                                                    })
                                                    .when(is_active_session, |el| {
                                                        el.child(status_pill(
                                                            "Active Session",
                                                            Palette::info_bg(),
                                                            Palette::info_border(),
                                                            Palette::info_ink(),
                                                        ))
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(Palette::ink_secondary())
                                                    .truncate()
                                                    .child(if show_email_sub {
                                                        format!(
                                                            "{} · folder /{} · warn {}d",
                                                            acc.email,
                                                            acc.effective_folder(),
                                                            acc.inactivity_warning_days
                                                        )
                                                    } else {
                                                        format!(
                                                            "folder /{} · warn {}d",
                                                            acc.effective_folder(),
                                                            acc.inactivity_warning_days
                                                        )
                                                    }),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_family(MONO_FONT)
                                            .text_color(Palette::ink_secondary())
                                            .child(format_relative_age(acc.last_refreshed_at, now)),
                                    )
                                    .child(if live_step.is_some() {
                                        status_pill(
                                            "Refreshing",
                                            Palette::info_bg(),
                                            Palette::info_border(),
                                            Palette::info_ink(),
                                        )
                                    } else {
                                        freshness_pill(freshness, None)
                                    })
                                    .child(
                                        Switch::new(SharedString::from(format!("acc-en-{id}")))
                                            .checked(acc.is_enabled)
                                            .disabled(self.state_load_error.is_some())
                                            .on_click(cx.listener(move |app, checked, window, cx| {
                                                app.toggle_account_enabled(id, *checked, window, cx);
                                            })),
                                    ),
                            ),
                    )
                    // Row 2: Quota bar
                    .child(
                        div()
                            .v_flex()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .h_flex()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(Palette::ink_muted())
                                            .child("Storage quota"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_family(MONO_FONT)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(Palette::ink_secondary())
                                            .child(acc.quota_summary()),
                                    ),
                            )
                            .child(progress_bar(acc.quota_ratio(), quota_color, 6.0)),
                    )
                    // Row 3: Live step progress
                    .when_some(live_step, |el, step| {
                        el.child(
                            div()
                                .v_flex()
                                .gap(px(6.0))
                                .p(px(10.0))
                                .rounded(px(8.0))
                                .bg(Palette::info_bg())
                                .border_1()
                                .border_color(Palette::info_border())
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(Palette::info_ink())
                                        .child(step.label),
                                )
                                .child(progress_bar(step.progress, Palette::info_ink(), 4.0)),
                        )
                    })
                    // Row 3b: Error callout
                    .when_some(
                        acc.last_error
                            .as_ref()
                            .filter(|_| !self.active_steps.contains_key(&id))
                            .cloned(),
                        |el, err| el.child(error_callout(err)),
                    )
                    // Row 4: Action bar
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
                                    .gap(px(8.0))
                                    .child(
                                        Button::new(SharedString::from(format!("acc-files-{id}")))
                                            .small()
                                            .icon(IconName::FolderOpen)
                                            .label("Browse Files")
                                            .disabled(self.is_busy)
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.open_files_for_account(id, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("acc-quota-{id}")))
                                            .small()
                                            .ghost()
                                            .label("Check Quota")
                                            .disabled(
                                                self.is_busy || self.state_load_error.is_some(),
                                            )
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.test_account_quota(
                                                    acc_for_quota.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        Button::new(SharedString::from(format!("acc-edit-{id}")))
                                            .small()
                                            .label("Edit")
                                            .disabled(
                                                self.is_busy || self.state_load_error.is_some(),
                                            )
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.open_account_dialog(
                                                    Some(acc_for_edit.clone()),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("acc-del-{id}")))
                                            .small()
                                            .ghost()
                                            .text_color(Palette::danger_ink())
                                            .label("Remove")
                                            .disabled(
                                                self.is_busy || self.state_load_error.is_some(),
                                            )
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.open_delete_account_dialog(
                                                    acc_for_del.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!("acc-run-{id}")))
                                            .small()
                                            .label("Refresh Now")
                                            .disabled(
                                                self.is_busy || self.state_load_error.is_some(),
                                            )
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.start_refresh_targets(
                                                    vec![acc_clone.clone()],
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            ),
                    )
            }))
    }
}
