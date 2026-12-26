use crate::state::{format_bytes, format_relative_age, FreshnessStatus};
use crate::ui::theme::{
    card, freshness_pill, outcome_pill, progress_bar, status_pill, truncated_line, Palette,
    MONO_FONT,
};
use crate::ui::{MegaManagerApp, NavSection};
use chrono::Utc;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, IconName, Sizable as _, StyledExt as _};

impl MegaManagerApp {
    pub fn render_dashboard(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Utc::now();
        let total_accounts = self.state.accounts.len();
        let enabled_accounts = self.state.accounts.iter().filter(|a| a.is_enabled).count();
        let fresh_count = self
            .state
            .accounts
            .iter()
            .filter(|a| matches!(a.freshness(now), FreshnessStatus::Fresh))
            .count();
        let due_count = self
            .state
            .accounts
            .iter()
            .filter(|a| matches!(a.freshness(now), FreshnessStatus::DueSoon))
            .count();
        let overdue_count = self
            .state
            .accounts
            .iter()
            .filter(|a| matches!(a.freshness(now), FreshnessStatus::Overdue))
            .count();

        let (used_bytes, total_bytes) = self.state.total_quota();
        let free_bytes = total_bytes.saturating_sub(used_bytes);
        let usage_ratio = if total_bytes > 0 {
            (used_bytes as f64 / total_bytes as f64) as f32
        } else {
            0.0
        };

        let due_targets: Vec<_> = self
            .state
            .accounts
            .iter()
            .filter(|a| a.is_due(now))
            .cloned()
            .collect();
        let all_targets: Vec<_> = self
            .state
            .accounts
            .iter()
            .filter(|a| a.is_enabled)
            .cloned()
            .collect();

        div()
            .v_flex()
            .gap(px(20.0))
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
                                    .child("Dashboard"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_secondary())
                                    .child(format!(
                                        "{enabled_accounts} of {total_accounts} accounts enabled · {} due for keepalive",
                                        due_targets.len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                Button::new("dash-add")
                                    .icon(IconName::Plus)
                                    .label("Add Account")
                                    .disabled(self.is_busy || self.state_load_error.is_some())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.open_account_dialog(None, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("dash-refresh-due")
                                    .primary()
                                    .loading(self.is_busy)
                                    .label(if self.is_busy {
                                        "Refreshing…"
                                    } else if !due_targets.is_empty() {
                                        "Refresh Due Accounts"
                                    } else {
                                        "Refresh All Accounts"
                                    })
                                    .disabled(
                                        self.is_busy
                                            || all_targets.is_empty()
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let targets = if !due_targets.is_empty() {
                                            due_targets.clone()
                                        } else {
                                            all_targets.clone()
                                        };
                                        app.start_refresh_targets(targets, window, cx);
                                    })),
                            ),
                    ),
            )
            // Aggregate storage + health strip (plain flex_row keeps default align-items: stretch
            // so both cards always match height; h_flex() would apply items_center()).
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(14.0))
                    // Storage Pool Card
                    .child(
                        card()
                            .flex_1()
                            .min_w(px(300.0))
                            .v_flex()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child("Combined MEGA Storage"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_family(MONO_FONT)
                                            .text_color(Palette::ink_secondary())
                                            .child(if total_bytes > 0 {
                                                format!("{} free", format_bytes(free_bytes))
                                            } else {
                                                "Run refresh to sync quota".to_string()
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_family(MONO_FONT)
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(Palette::ink_primary())
                                    .child(if total_bytes > 0 {
                                        format!(
                                            "{} / {}",
                                            format_bytes(used_bytes),
                                            format_bytes(total_bytes)
                                        )
                                    } else {
                                        "—".to_string()
                                    }),
                            )
                            .child(progress_bar(usage_ratio, Palette::accent(), 7.0)),
                    )
                    // Inactivity Health Card
                    .child(
                        card()
                            .flex_1()
                            .min_w(px(300.0))
                            .v_flex()
                            .justify_between()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::ink_primary())
                                    .child("Inactivity Health"),
                            )
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(status_pill(
                                        format!("{fresh_count} Fresh"),
                                        Palette::fresh_bg(),
                                        Palette::fresh_border(),
                                        Palette::fresh_ink(),
                                    ))
                                    .child(status_pill(
                                        format!("{due_count} Due"),
                                        Palette::due_bg(),
                                        Palette::due_border(),
                                        Palette::due_ink(),
                                    ))
                                    .child(status_pill(
                                        format!("{overdue_count} Overdue"),
                                        Palette::danger_bg(),
                                        Palette::danger_border(),
                                        Palette::danger_ink(),
                                    )),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(Palette::ink_muted())
                                    .child("MEGA flags free accounts after ~90 days without activity."),
                            ),
                    ),
            )
            // Account Quick Overview
            .child(
                card()
                    .v_flex()
                    .gap(px(12.0))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::ink_primary())
                                    .child("Accounts at a Glance"),
                            )
                            .child(
                                Button::new("dash-goto-accounts")
                                    .ghost()
                                    .small()
                                    .label("Manage & Reorder →")
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.nav = NavSection::Accounts;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.state.accounts.is_empty(), |el| {
                        el.child(
                            div()
                                .py(px(18.0))
                                .text_sm()
                                .text_color(Palette::ink_muted())
                                .child("No MEGA accounts yet. Click Add Account to store credentials securely in Windows Credential Manager."),
                        )
                    })
                    .children(self.state.accounts.iter().map(|acc| {
                        let freshness = acc.freshness(now);
                        let id = acc.id;
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(Palette::surface_elevated())
                            .border_1()
                            .border_color(Palette::border())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .v_flex()
                                    .gap(px(2.0))
                                    .child(
                                        div().w_full().h_flex().child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(Palette::ink_primary())
                                                .child(acc.display_name().to_string()),
                                        ),
                                    )
                                    .child(truncated_line(
                                        format!("{} · {}", acc.email, acc.quota_summary()),
                                        Palette::ink_muted(),
                                        false,
                                    )),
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
                                    .child(freshness_pill(freshness, None))
                                    .child(
                                        Button::new(SharedString::from(format!("dash-browse-{id}")))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::FolderOpen)
                                            .label("Files")
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.open_files_for_account(id, window, cx);
                                            })),
                                    ),
                            )
                    })),
            )
            // Recent Activity Preview
            .child(
                card()
                    .v_flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::ink_primary())
                                    .child("Recent Activity"),
                            )
                            .child(
                                Button::new("dash-goto-logs")
                                    .ghost()
                                    .small()
                                    .label("All Logs →")
                                    .on_click(cx.listener(|app, _, _, cx| {
                                        app.nav = NavSection::Logs;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .when(self.state.history.is_empty(), |el| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(Palette::ink_muted())
                                .child("No refresh runs recorded yet."),
                        )
                    })
                    .children(self.state.history.iter().take(5).map(|entry| {
                        let full_tooltip =
                            SharedString::from(format!("{}: {}", entry.account_email, entry.message));
                        div()
                            .id(SharedString::from(format!("dash-log-{}", entry.id)))
                            .w_full()
                            .min_w_0()
                            .h(px(32.0))
                            .px(px(8.0))
                            .rounded(px(8.0))
                            .h_flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(Palette::surface_hover()))
                            .active(|s| s.bg(Palette::surface_active()))
                            .tooltip(move |window, cx| {
                                Tooltip::new(full_tooltip.clone()).build(window, cx)
                            })
                            .on_click(cx.listener(|app, _, _, cx| {
                                app.nav = NavSection::Logs;
                                cx.notify();
                            }))
                            .child(outcome_pill(entry.outcome))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(220.0))
                                    .h_flex()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child(entry.account_email.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(Palette::ink_secondary())
                                    .truncate()
                                    .child(entry.message.clone()),
                            )
                    })),
            )
    }
}
