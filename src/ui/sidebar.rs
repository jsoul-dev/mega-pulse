use crate::state::TransferStatus;
use crate::ui::theme::{status_pill, truncated_line, Palette};
use crate::ui::{MegaManagerApp, NavSection, UpdateUiState, BRAND_LOGO_ASSET};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Icon, StyledExt as _};

impl MegaManagerApp {
    pub fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let active_transfers = self
            .state
            .transfers
            .iter()
            .filter(|t| t.status == TransferStatus::Running)
            .count();
        let active_mount_count = self.fuse_mounts.iter().filter(|m| m.is_enabled).count();
        let active_session_account = self
            .active_session_account
            .and_then(|id| self.state.find_account(id))
            .map(|a| (a.display_name().to_string(), a.email.clone()));

        div()
            .w(px(236.0))
            .flex_shrink_0()
            .h_full()
            .bg(Palette::sidebar())
            .border_r_1()
            .border_color(Palette::border())
            .v_flex()
            .p(px(14.0))
            .gap(px(12.0))
            // Brand Header (pinned top)
            .child(
                div()
                    .flex_shrink_0()
                    .h_flex()
                    .items_center()
                    .gap(px(10.0))
                    .px(px(6.0))
                    .py(px(6.0))
                    .child(
                        div()
                            .size(px(34.0))
                            .flex_shrink_0()
                            .rounded(px(9.0))
                            .bg(Palette::mega_red())
                            .items_center()
                            .justify_center()
                            .flex()
                            .child(
                                svg()
                                    .path(BRAND_LOGO_ASSET)
                                    .size(px(23.0))
                                    .text_color(gpui::white()),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .v_flex()
                            .gap(px(1.0))
                            .child(
                                div().w_full().h_flex().child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(Palette::ink_primary())
                                        .child("MEGA Pulse"),
                                ),
                            )
                            .child(truncated_line(
                                format!("v{} · MEGAcmd", env!("CARGO_PKG_VERSION")),
                                Palette::ink_muted(),
                                false,
                            )),
                    ),
            )
            // Scrollable Navigation Items (flush left-aligned with right-pinned badges)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .child(
                        div()
                            .v_flex()
                            .gap(px(4.0))
                            .pr(px(4.0))
                            .children(NavSection::all().iter().copied().map(|section| {
                                let active = self.nav == section;
                                let badge: Option<(String, Hsla, Hsla)> = match section {
                                    NavSection::Accounts if !self.state.accounts.is_empty() => {
                                        Some((
                                            self.state.accounts.len().to_string(),
                                            Palette::surface_hover(),
                                            Palette::ink_secondary(),
                                        ))
                                    }
                                    NavSection::Files if active_mount_count > 0 => Some((
                                        format!("{active_mount_count}M"),
                                        Palette::fresh_bg(),
                                        Palette::fresh_ink(),
                                    )),
                                    NavSection::Transfers if active_transfers > 0 => Some((
                                        active_transfers.to_string(),
                                        Palette::info_bg(),
                                        Palette::info_ink(),
                                    )),
                                    NavSection::Scheduler if !self.state.jobs.is_empty() => Some((
                                        self.state.jobs.len().to_string(),
                                        Palette::surface_hover(),
                                        Palette::ink_secondary(),
                                    )),
                                    NavSection::Settings => match &self.update_state {
                                        UpdateUiState::Available(_) => Some((
                                            "New".to_string(),
                                            Palette::info_bg(),
                                            Palette::info_ink(),
                                        )),
                                        UpdateUiState::Downloading { .. } => Some((
                                            "…".to_string(),
                                            Palette::info_bg(),
                                            Palette::info_ink(),
                                        )),
                                        UpdateUiState::ReadyToRestart(_) => Some((
                                            "Ready".to_string(),
                                            Palette::fresh_bg(),
                                            Palette::fresh_ink(),
                                        )),
                                        _ => None,
                                    },
                                    _ => None,
                                };

                                div()
                                    .id(SharedString::from(format!("nav-{section:?}")))
                                    .w_full()
                                    .h(px(36.0))
                                    .px(px(10.0))
                                    .rounded(px(9.0))
                                    .h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .when(active, |el| el.bg(Palette::surface_elevated()))
                                    .when(!active, |el| {
                                        el.hover(|s| s.bg(Palette::surface_hover()))
                                            .active(|s| s.bg(Palette::surface_active()))
                                    })
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        app.nav = section;
                                        if section == NavSection::Files {
                                            app.ensure_active_session_loaded(window, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .h_flex()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(
                                                Icon::new(section.icon())
                                                    .size(px(15.0))
                                                    .flex_shrink_0()
                                                    .text_color(if active {
                                                        Palette::info_ink()
                                                    } else {
                                                        Palette::ink_muted()
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_sm()
                                                    .font_weight(if active {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(if active {
                                                        Palette::ink_primary()
                                                    } else {
                                                        Palette::ink_secondary()
                                                    })
                                                    .child(section.label()),
                                            ),
                                    )
                                    .when_some(badge, |el, (b, bg, fg)| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(7.0))
                                                .py(px(1.0))
                                                .rounded(px(999.0))
                                                .bg(bg)
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(fg)
                                                .child(b),
                                        )
                                    })
                            })),
                    ),
            )
            // Active Session & WinFsp Mount Footer (pinned bottom)
            .child(
                div()
                    .flex_shrink_0()
                    .p(px(11.0))
                    .rounded(px(10.0))
                    .bg(Palette::surface())
                    .border_1()
                    .border_color(Palette::border())
                    .v_flex()
                    .gap(px(6.0))
                    .child(
                        div()
                            .h_flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(Palette::ink_muted())
                                    .child("MEGAcmd Active Session"),
                            )
                            .child(
                                div()
                                    .size(px(7.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(if active_session_account.is_some() {
                                        Palette::fresh_ink()
                                    } else {
                                        Palette::ink_muted()
                                    }),
                            ),
                    )
                    .child(match active_session_account {
                        Some((display_name, email)) => {
                            let show_email = !display_name.eq_ignore_ascii_case(&email);
                            let tip = SharedString::from(if show_email {
                                format!("Active MEGAcmd session: {display_name} ({email})")
                            } else {
                                format!("Active MEGAcmd session: {email}")
                            });
                            div()
                                .id("sidebar-session-btn")
                                .w_full()
                                .h_flex()
                                .items_center()
                                .px(px(6.0))
                                .py(px(5.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .hover(|s| s.bg(Palette::surface_hover()))
                                .active(|s| s.bg(Palette::surface_active()))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .on_click(cx.listener(|app, _, window, cx| {
                                    if let Some(active_id) = app.active_session_account {
                                        if app.browser_account_id != Some(active_id) {
                                            app.browser_account_id = Some(active_id);
                                            app.browser_path = "/".to_string();
                                            app.browser_entries.clear();
                                            app.browser_loaded_for = None;
                                            app.browser_error = None;
                                        }
                                    }
                                    app.nav = NavSection::Files;
                                    app.ensure_active_session_loaded(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .v_flex()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .h_flex()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(Palette::ink_primary())
                                                        .child(display_name),
                                                ),
                                        )
                                        .when(show_email, |el| {
                                            el.child(
                                                div()
                                                    .w_full()
                                                    .h_flex()
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_xs()
                                                            .text_color(Palette::ink_muted())
                                                            .child(email),
                                                    ),
                                            )
                                        }),
                                )
                                .into_any_element()
                        }
                        None => div()
                            .text_xs()
                            .text_color(Palette::ink_secondary())
                            .child("No active session")
                            .into_any_element(),
                    })
                    .when(active_mount_count > 0, |el| {
                        let mount_label = if active_mount_count == 1 {
                            "1 WinFsp Mount".to_string()
                        } else {
                            format!("{active_mount_count} WinFsp Mounts")
                        };
                        el.child(status_pill(
                            mount_label,
                            Palette::fresh_bg(),
                            Palette::fresh_border(),
                            Palette::fresh_ink(),
                        ))
                    }),
            )
    }
}
