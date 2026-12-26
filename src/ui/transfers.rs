use crate::state::{format_bytes, TransferDirection, TransferStatus};
use crate::ui::theme::{card, error_callout, transfer_pill, Palette, MONO_FONT};
use crate::ui::MegaManagerApp;
use chrono::Local;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::notification::Notification;
use gpui_component::spinner::Spinner;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, WindowExt as _};

impl MegaManagerApp {
    pub fn render_transfers(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_count = self
            .state
            .transfers
            .iter()
            .filter(|t| t.status == TransferStatus::Running)
            .count();
        let completed_count = self
            .state
            .transfers
            .iter()
            .filter(|t| t.status == TransferStatus::Completed)
            .count();
        let failed_count = self
            .state
            .transfers
            .iter()
            .filter(|t| t.status == TransferStatus::Failed)
            .count();

        let target_account = self
            .active_session_account
            .and_then(|id| self.state.find_account(id))
            .or_else(|| self.state.auto_select_account());
        let target_account_id = target_account.map(|a| a.id);
        let upload_tooltip = target_account
            .map(|a| format!("Upload to {} (/)", a.display_name()))
            .unwrap_or_else(|| "Add an account to upload files".to_string());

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
                            .min_w(px(220.0))
                            .v_flex()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(Palette::ink_primary())
                                    .child("Transfers"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_secondary())
                                    .child(format!(
                                        "{active_count} active · {completed_count} completed · {failed_count} failed"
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
                                Button::new("tr-clear")
                                    .label("Clear Completed")
                                    .disabled(
                                        completed_count == 0 || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        if let Some(cleared) = app.update_state(window, cx, |s| {
                                            Ok(s.clear_completed_transfers())
                                        }) {
                                            window.push_notification(
                                                Notification::info(format!(
                                                    "Cleared {cleared} completed transfer(s)."
                                                )),
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                Button::new("tr-upload")
                                    .primary()
                                    .icon(IconName::ArrowUp)
                                    .label("Upload Files…")
                                    .tooltip(upload_tooltip)
                                    .disabled(
                                        target_account_id.is_none()
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(id) = target_account_id {
                                            app.queue_upload_files(
                                                id,
                                                "/".to_string(),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            )
            // Empty state
            .when(self.state.transfers.is_empty(), |el| {
                el.child(
                    card()
                        .v_flex()
                        .items_center()
                        .gap(px(10.0))
                        .py(px(36.0))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(Palette::ink_primary())
                                .child("No transfers yet"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(Palette::ink_secondary())
                                .child("Upload files here or download files from the Files & Mount view."),
                        ),
                )
            })
            // Transfer Rows
            .children(self.state.transfers.iter().map(|t| {
                let t_retry = t.clone();
                let ts = t
                    .created_at
                    .with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string();
                let direction_arrow = match t.direction {
                    TransferDirection::Upload => "→",
                    TransferDirection::Download => "←",
                };
                let route_line = format!("{} {direction_arrow} {}", t.local_path, t.remote_path);

                card()
                    .v_flex()
                    .gap(px(8.0))
                    .p(px(14.0))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        Icon::new(match t.direction {
                                            TransferDirection::Upload => IconName::ArrowUp,
                                            TransferDirection::Download => IconName::ArrowDown,
                                        })
                                        .size(px(16.0))
                                        .flex_shrink_0()
                                        .text_color(Palette::info_ink()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .v_flex()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(Palette::ink_primary())
                                                    .truncate()
                                                    .child(t.file_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(Palette::ink_muted())
                                                    .truncate()
                                                    .child(format!(
                                                        "{} · {} · {} · {}",
                                                        t.direction.label(),
                                                        t.account_email,
                                                        format_bytes(t.size_bytes),
                                                        ts
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(t.status == TransferStatus::Running, |el| {
                                        el.child(Spinner::new().small())
                                    })
                                    .child(transfer_pill(t.status))
                                    .when(t.status == TransferStatus::Failed, |el| {
                                        el.child(
                                            Button::new(SharedString::from(format!(
                                                "tr-retry-{}",
                                                t.id
                                            )))
                                            .small()
                                            .label("Retry")
                                            .disabled(
                                                self.is_busy || self.state_load_error.is_some(),
                                            )
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.retry_transfer(t_retry.clone(), window, cx);
                                            })),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .text_xs()
                            .font_family(MONO_FONT)
                            .text_color(Palette::ink_secondary())
                            .truncate()
                            .child(route_line),
                    )
                    .when_some(t.error.clone(), |el, err| el.child(error_callout(err)))
            }))
    }
}
