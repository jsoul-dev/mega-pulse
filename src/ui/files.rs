use crate::mega_client;
use crate::state::format_bytes;
use crate::ui::theme::{card, error_callout, status_pill, Palette, MONO_FONT};
use crate::ui::{MegaManagerApp, UiEvent};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::Input;
use gpui_component::scroll::ScrollableElement as _;
use gpui_component::spinner::Spinner;
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _, StyledExt as _};
use std::sync::Arc;

impl MegaManagerApp {
    pub fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_account_id = self
            .browser_account_id
            .or_else(|| self.state.accounts.first().map(|a| a.id));
        let selected_account = selected_account_id.and_then(|id| self.state.find_account(id));
        let is_connected = selected_account_id.is_some()
            && self.active_session_account == selected_account_id;

        let search_raw = self.browser_search.read(cx).value().trim().to_string();
        let search_query = search_raw.to_ascii_lowercase();
        let filtered_entries: Vec<_> = self
            .browser_entries
            .iter()
            .filter(|e| {
                search_query.is_empty() || e.name.to_ascii_lowercase().contains(&search_query)
            })
            .cloned()
            .collect();

        let current_path = self.browser_path.clone();
        let can_go_up = current_path != "/" && !current_path.is_empty();
        let parent_path = if can_go_up {
            match current_path.trim_end_matches('/').rsplit_once('/') {
                Some(("", _)) | None => "/".to_string(),
                Some((parent, _)) => parent.to_string(),
            }
        } else {
            "/".to_string()
        };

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
                                    .child("Files & Mount"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_secondary())
                                    .child("Browse remote MEGA drives directly via MEGAcmd or mount locally as a Windows drive using WinFsp."),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .h_flex()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                Button::new("files-new-folder")
                                    .small()
                                    .icon(IconName::FolderClosed)
                                    .label("New Folder")
                                    .disabled(!is_connected || self.browser_loading || self.file_op_busy)
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(acc_id) = selected_account_id {
                                            app.open_new_folder_dialog(acc_id, window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("files-upload")
                                    .small()
                                    .primary()
                                    .icon(IconName::ArrowUp)
                                    .label("Upload…")
                                    .disabled(
                                        selected_account_id.is_none()
                                            || self.browser_loading
                                            || self.state_load_error.is_some(),
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(acc_id) = selected_account_id {
                                            app.queue_upload_files(
                                                acc_id,
                                                app.browser_path.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                Button::new("files-refresh")
                                    .small()
                                    .loading(self.browser_loading)
                                    .label(if self.browser_loading {
                                        "Loading…"
                                    } else {
                                        "Reload"
                                    })
                                    .disabled(
                                        selected_account_id.is_none()
                                            || self.browser_loading
                                            || self.is_busy,
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(acc_id) = selected_account_id {
                                            app.load_remote_directory(
                                                acc_id,
                                                app.browser_path.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    ),
            )
            // Account switcher strip
            .child(
                card()
                    .p(px(12.0))
                    .h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .when(self.state.accounts.is_empty(), |el| {
                        el.justify_between()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(Palette::ink_muted())
                                    .child("Add a MEGA account first to browse remote files or mount drives via WinFsp."),
                            )
                            .child(
                                Button::new("files-empty-add-acc")
                                    .primary()
                                    .small()
                                    .icon(IconName::Plus)
                                    .label("Add Account")
                                    .disabled(self.state_load_error.is_some())
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.open_account_dialog(None, window, cx);
                                    })),
                            )
                    })
                    .children(self.state.accounts.iter().map(|acc| {
                        let id = acc.id;
                        let selected = selected_account_id == Some(id);
                        let connected = self.active_session_account == Some(id);
                        Button::new(SharedString::from(format!("files-acc-{id}")))
                            .small()
                            .when(selected, |b| b.primary())
                            .when(!selected, |b| b.ghost())
                            .disabled(self.browser_loading || self.is_busy)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.load_remote_directory(id, "/".to_string(), window, cx);
                            }))
                            .child(
                                div()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .size(px(7.0))
                                            .flex_shrink_0()
                                            .rounded_full()
                                            .bg(if connected {
                                                Palette::fresh_ink()
                                            } else {
                                                Palette::ink_muted()
                                            }),
                                    )
                                    .child(acc.display_name().to_string()),
                            )
                    })),
            )
            // WinFsp Drive Mount Control Bar
            .child(
                card()
                    .p(px(14.0))
                    .v_flex()
                    .gap(px(10.0))
                    .child(
                        div()
                            .h_flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .h_flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_primary())
                                            .child("WinFsp Local Drive Mount"),
                                    )
                                    .child(if self.winfsp_installed {
                                        status_pill(
                                            "WinFsp Ready",
                                            Palette::fresh_bg(),
                                            Palette::fresh_border(),
                                            Palette::fresh_ink(),
                                        )
                                    } else {
                                        status_pill(
                                            "WinFsp Not Detected",
                                            Palette::due_bg(),
                                            Palette::due_border(),
                                            Palette::due_ink(),
                                        )
                                    }),
                            )
                            .child({
                                let already_mounted = is_connected
                                    && self
                                        .fuse_mounts
                                        .iter()
                                        .any(|m| m.is_enabled && m.remote_path == self.browser_path);
                                let ro_disabled = !is_connected
                                    || !self.winfsp_installed
                                    || self.fuse_busy
                                    || already_mounted;
                                let desired_mount_name = {
                                    let base_name = selected_account
                                        .map(|acc| {
                                            let base: String = acc
                                                .display_name()
                                                .chars()
                                                .filter(|c| c.is_ascii_alphanumeric())
                                                .take(18)
                                                .collect();
                                            let base = if base.is_empty() {
                                                "MEGA".to_string()
                                            } else {
                                                base
                                            };
                                            if self.browser_path == "/" {
                                                base
                                            } else {
                                                let sub: String = self
                                                    .browser_path
                                                    .rsplit('/')
                                                    .next()
                                                    .unwrap_or("")
                                                    .chars()
                                                    .filter(|c| c.is_ascii_alphanumeric())
                                                    .take(14)
                                                    .collect();
                                                if sub.is_empty() {
                                                    base
                                                } else {
                                                    format!("{base}_{sub}")
                                                }
                                            }
                                        })
                                        .unwrap_or_else(|| "MEGA".to_string());
                                    // Disambiguate colliding mount names across all mounts (enabled or disabled).
                                    if !self
                                        .fuse_mounts
                                        .iter()
                                        .any(|m| m.name.eq_ignore_ascii_case(&base_name))
                                    {
                                        base_name
                                    } else {
                                        let mut idx = 2u32;
                                        loop {
                                            let candidate = format!("{base_name}_{idx}");
                                            if !self
                                                .fuse_mounts
                                                .iter()
                                                .any(|m| m.name.eq_ignore_ascii_case(&candidate))
                                            {
                                                break candidate;
                                            }
                                            idx += 1;
                                        }
                                    }
                                };
                                let mount_name_click = desired_mount_name.clone();
                                div()
                                    .flex_shrink_0()
                                    .h_flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        div()
                                            .id("fuse-ro-row")
                                            .h_flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .py(px(2.0))
                                            .when(!ro_disabled, |el| {
                                                el.cursor_pointer().on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(|app, _, _, cx| {
                                                        app.fuse_read_only = !app.fuse_read_only;
                                                        cx.notify();
                                                    }),
                                                )
                                            })
                                            .when(ro_disabled, |el| el.opacity(0.55))
                                            .child(
                                                div().flex_shrink_0().child(
                                                    Switch::new("fuse-ro-sw")
                                                        .checked(self.fuse_read_only)
                                                        .disabled(ro_disabled)
                                                        .on_click(cx.listener(
                                                            |app, checked, _, cx| {
                                                                app.fuse_read_only = *checked;
                                                                cx.notify();
                                                            },
                                                        )),
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(Palette::ink_secondary())
                                                    .child("Read-only"),
                                            ),
                                    )
                                    .child(
                                        Button::new("fuse-mount-btn")
                                            .small()
                                            .loading(self.fuse_busy)
                                            .label(if self.fuse_busy {
                                                "Working…"
                                            } else if already_mounted {
                                                "Folder Mounted"
                                            } else {
                                                "Mount Current Folder"
                                            })
                                            .disabled(
                                                !is_connected
                                                    || !self.winfsp_installed
                                                    || self.browser_loading
                                                    || self.fuse_busy
                                                    || already_mounted,
                                            )
                                            .on_click(cx.listener(move |app, _, _, cx| {
                                                let Some(acc) = selected_account_id
                                                    .and_then(|id| app.state.find_account(id))
                                                else {
                                                    return;
                                                };
                                                let mount_name = mount_name_click.clone();
                                                let remote_path = app.browser_path.clone();
                                                let ro = app.fuse_read_only;
                                                let lock = Arc::clone(&app.mega_op_lock);
                                                let tx = app.event_tx.clone();
                                                let expected_email = acc.email.clone();
                                                app.fuse_busy = true;
                                                app.rt.spawn(async move {
                                                    let _guard = lock.lock().await;
                                                    if let Err(err) =
                                                        crate::ui::ops::verify_active_session_matches(
                                                            &expected_email,
                                                        )
                                                        .await
                                                    {
                                                        let _ = tx.send(UiEvent::FuseOpFinished);
                                                        let _ = tx.send(UiEvent::ToastError(
                                                            err.to_string(),
                                                        ));
                                                        return;
                                                    }
                                                    match mega_client::add_fuse_mount(
                                                        &mount_name,
                                                        &remote_path,
                                                        ro,
                                                    )
                                                    .await
                                                    {
                                                        Ok(drive) => {
                                                            let mounts =
                                                                mega_client::list_fuse_mounts()
                                                                    .await
                                                                    .unwrap_or_default();
                                                            let _ = tx.send(
                                                                UiEvent::FuseMountsUpdated(mounts),
                                                            );
                                                            let msg = match drive {
                                                                Some(d) => format!(
                                                                    "Mounted {remote_path} as '{mount_name}' on {d}."
                                                                ),
                                                                None => format!(
                                                                    "Mounted {remote_path} as '{mount_name}'."
                                                                ),
                                                            };
                                                            let _ =
                                                                tx.send(UiEvent::ToastSuccess(msg));
                                                        }
                                                        Err(err) => {
                                                            let _ = tx.send(UiEvent::FuseOpFinished);
                                                            let _ = tx.send(UiEvent::ToastError(
                                                                err.to_string(),
                                                            ));
                                                        }
                                                    }
                                                });
                                                cx.notify();
                                            })),
                                    )
                            }),
                    )
                    .when(!self.fuse_mounts.is_empty(), |el| {
                        el.child(
                            div()
                                .v_flex()
                                .gap(px(6.0))
                                .children(self.fuse_mounts.iter().cloned().map(|m| {
                                    let m_name = m.name.clone();
                                    let m_for_unmount = m.clone();
                                    div()
                                        .h_flex()
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .px(px(10.0))
                                        .py(px(7.0))
                                        .rounded(px(8.0))
                                        .bg(Palette::surface_elevated())
                                        .border_1()
                                        .border_color(Palette::border())
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .h_flex()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(px(8.0))
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(Palette::ink_primary())
                                                        .child(m.name),
                                                )
                                                .child({
                                                    let route_label = format!(
                                                        "{} → {}",
                                                        m.local_path, m.remote_path
                                                    );
                                                    let route_tip =
                                                        SharedString::from(route_label.clone());
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "mount-path-{m_name}"
                                                        )))
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_xs()
                                                        .font_family(MONO_FONT)
                                                        .text_color(Palette::ink_secondary())
                                                        .truncate()
                                                        .tooltip(move |window, cx| {
                                                            Tooltip::new(route_tip.clone())
                                                                .build(window, cx)
                                                        })
                                                        .child(route_label)
                                                })
                                                .when(m.is_read_only, |el| {
                                                    el.child(status_pill(
                                                        "Read-only",
                                                        Palette::info_bg(),
                                                        Palette::info_border(),
                                                        Palette::info_ink(),
                                                    ))
                                                })
                                                .child(if m.is_enabled {
                                                    status_pill(
                                                        "Active",
                                                        Palette::fresh_bg(),
                                                        Palette::fresh_border(),
                                                        Palette::fresh_ink(),
                                                    )
                                                } else {
                                                    status_pill(
                                                        "Disabled",
                                                        Palette::due_bg(),
                                                        Palette::due_border(),
                                                        Palette::due_ink(),
                                                    )
                                                }),
                                        )
                                        .child({
                                            let drive_open_target = if m.is_enabled {
                                                resolve_openable_mount_path(&m.local_path)
                                            } else {
                                                None
                                            };
                                            div()
                                                .flex_shrink_0()
                                                .h_flex()
                                                .items_center()
                                                .gap(px(8.0))
                                                .when_some(drive_open_target, |el, drive_path| {
                                                    el.child(
                                                        Button::new(SharedString::from(format!(
                                                            "open-mount-{m_name}"
                                                        )))
                                                        .ghost()
                                                        .small()
                                                        .icon(IconName::FolderOpen)
                                                        .label("Open")
                                                        .disabled(self.fuse_busy)
                                                        .on_click(move |_, _, _| {
                                                            #[cfg(windows)]
                                                            {
                                                                let _ = std::process::Command::new(
                                                                    explorer_exe_path(),
                                                                )
                                                                .arg(&drive_path)
                                                                .spawn();
                                                            }
                                                        }),
                                                    )
                                                })
                                                .child(
                                                    Button::new(SharedString::from(format!(
                                                        "unmount-{m_name}"
                                                    )))
                                                    .ghost()
                                                    .small()
                                                    .text_color(Palette::danger_ink())
                                                    .label("Unmount")
                                                    .disabled(self.fuse_busy)
                                                    .on_click(cx.listener(
                                                        move |app, _, window, cx| {
                                                            app.open_unmount_dialog(
                                                                m_for_unmount.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                                )
                                        })
                                })),
                        )
                    }),
            )
            // Path Breadcrumb + Search Bar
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
                            .h_flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                Button::new("files-up")
                                    .small()
                                    .icon(IconName::ArrowUp)
                                    .label("Up")
                                    .disabled(
                                        !is_connected || !can_go_up || self.browser_loading,
                                    )
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        if let Some(acc_id) = selected_account_id {
                                            app.load_remote_directory(
                                                acc_id,
                                                parent_path.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(8.0))
                                    .bg(Palette::surface())
                                    .border_1()
                                    .border_color(Palette::border())
                                    .text_xs()
                                    .font_family(MONO_FONT)
                                    .text_color(Palette::ink_primary())
                                    .truncate()
                                    .child(current_path.clone()),
                            ),
                    )
                    .child(
                        div()
                            .w(px(220.0))
                            .flex_shrink_0()
                            .child(Input::new(&self.browser_search)),
                    ),
            )
            // Error callout if any
            .when_some(self.browser_error.clone(), |el, err| {
                el.child(error_callout(err))
            })
            // Directory Listing Table
            .child(
                card()
                    .p(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .overflow_x_scrollbar()
                            .child(
                                div()
                                    .min_w(px(560.0))
                                    .v_flex()
                                    // Table header
                                    .child(
                                        div()
                                            .h_flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .px(px(14.0))
                                            .py(px(10.0))
                                            .rounded_t(px(13.0))
                                            .bg(Palette::surface_elevated())
                                            .border_b_1()
                                            .border_color(Palette::border())
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(Palette::ink_muted())
                                            .child(div().flex_1().min_w(px(140.0)).child("Name"))
                                            .child(div().w(px(76.0)).flex_shrink_0().child("Size"))
                                            .child(
                                                div().w(px(136.0)).flex_shrink_0().child("Modified"),
                                            )
                                            .child(
                                                div()
                                                    .w(px(196.0))
                                                    .flex_shrink_0()
                                                    .text_right()
                                                    .child("Actions"),
                                            ),
                                    )
                                    .when(self.browser_loading, |el| {
                                        el.child(
                                            div()
                                                .h_flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(10.0))
                                                .py(px(36.0))
                                                .text_sm()
                                                .text_color(Palette::ink_secondary())
                                                .child(Spinner::new().small())
                                                .child("Loading MEGA directory…"),
                                        )
                                    })
                                    .when(!self.browser_loading && !is_connected, |el| {
                                        el.child(
                                            div()
                                                .v_flex()
                                                .items_center()
                                                .gap(px(10.0))
                                                .py(px(36.0))
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .text_color(Palette::ink_secondary())
                                                        .child(match selected_account {
                                                            Some(acc) => format!(
                                                                "Click below to connect MEGAcmd to {} and browse Cloud Drive.",
                                                                acc.display_name()
                                                            ),
                                                            None => "Add a MEGA account to browse files."
                                                                .to_string(),
                                                        }),
                                                )
                                                .when_some(selected_account_id, |el, acc_id| {
                                                    el.child(
                                                        Button::new("files-connect-now")
                                                            .primary()
                                                            .small()
                                                            .label("Connect & Load Files")
                                                            .disabled(
                                                                self.browser_loading || self.is_busy,
                                                            )
                                                            .on_click(cx.listener(
                                                                move |app, _, window, cx| {
                                                                    app.load_remote_directory(
                                                                        acc_id,
                                                                        "/".to_string(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                }),
                                        )
                                    })
                                    .when(
                                        !self.browser_loading
                                            && is_connected
                                            && filtered_entries.is_empty(),
                                        |el| {
                                            let is_filtered = !search_raw.is_empty();
                                            let dir_loaded = self
                                                .browser_loaded_for
                                                .as_ref()
                                                .is_some_and(|(id, p)| {
                                                    Some(*id) == selected_account_id
                                                        && p == &self.browser_path
                                                });
                                            el.child(
                                                div()
                                                    .v_flex()
                                                    .items_center()
                                                    .gap(px(10.0))
                                                    .py(px(32.0))
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .text_color(Palette::ink_muted())
                                                            .child(if is_filtered {
                                                                format!("No files match \"{search_raw}\".")
                                                            } else if dir_loaded {
                                                                "This folder is empty.".to_string()
                                                            } else {
                                                                "Directory not loaded yet.".to_string()
                                                            }),
                                                    )
                                                    .when(!is_filtered && !dir_loaded, |el| {
                                                        el.when_some(
                                                            selected_account_id,
                                                            |el, acc_id| {
                                                                let path = self.browser_path.clone();
                                                                el.child(
                                                                    Button::new("files-load-now")
                                                                        .small()
                                                                        .primary()
                                                                        .label("Load Files")
                                                                        .disabled(
                                                                            self.browser_loading
                                                                                || self.is_busy,
                                                                        )
                                                                        .on_click(cx.listener(
                                                                            move |app, _, window, cx| {
                                                                                app.load_remote_directory(
                                                                                    acc_id,
                                                                                    path.clone(),
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        )),
                                                                )
                                                            },
                                                        )
                                                    })
                                                    .when(is_filtered, |el| {
                                                        el.child(
                                                            Button::new("files-clear-filter")
                                                                .small()
                                                                .label("Clear Filter")
                                                                .on_click(cx.listener(
                                                                    |app, _, window, cx| {
                                                                        app.browser_search.update(
                                                                            cx,
                                                                            |s, cx| {
                                                                                s.set_value(
                                                                                    String::new(),
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            },
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        )
                                                    }),
                                            )
                                        },
                                    )
                                    .when(!self.browser_loading && is_connected, |el| {
                                        let row_count = filtered_entries.len();
                                        el.children(filtered_entries.into_iter().enumerate().map(
                                            move |(ix, entry)| {
                                                let acc_id = selected_account_id
                                                    .unwrap_or(uuid::Uuid::nil());
                                                let entry_open = entry.clone();
                                                let entry_dl = entry.clone();
                                                let entry_share = entry.clone();
                                                let entry_ren = entry.clone();
                                                let entry_del = entry.clone();
                                                let reload_dir = current_path.clone();
                                                let is_last = ix + 1 == row_count;

                                                div()
                                                    .h_flex()
                                                    .items_center()
                                                    .gap(px(8.0))
                                                    .px(px(14.0))
                                                    .py(px(7.0))
                                                    .when(!is_last, |r| {
                                                        r.border_b_1()
                                                            .border_color(Palette::border())
                                                    })
                                                    .when(is_last, |r| r.rounded_b(px(13.0)))
                                                    .hover(|s| s.bg(Palette::surface_hover()))
                                                    // Name cell
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w(px(140.0))
                                                            .overflow_hidden()
                                                            .h_flex()
                                                            .items_center()
                                                            .gap(px(8.0))
                                                            .child(if entry.is_dir {
                                                                let tip = SharedString::from(
                                                                    entry.path.clone(),
                                                                );
                                                                div()
                                                                    .id(SharedString::from(format!(
                                                                        "fdir-{ix}"
                                                                    )))
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .h_flex()
                                                                    .items_center()
                                                                    .gap(px(8.0))
                                                                    .py(px(2.0))
                                                                    .rounded(px(6.0))
                                                                    .cursor_pointer()
                                                                    .tooltip(move |window, cx| {
                                                                        Tooltip::new(tip.clone())
                                                                            .build(window, cx)
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |app, _, window, cx| {
                                                                            app.load_remote_directory(
                                                                                acc_id,
                                                                                entry_open
                                                                                    .path
                                                                                    .clone(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    ))
                                                                    .child(
                                                                        Icon::new(
                                                                            IconName::FolderClosed,
                                                                        )
                                                                        .size(px(15.0))
                                                                        .flex_shrink_0()
                                                                        .text_color(
                                                                            Palette::info_ink(),
                                                                        ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .truncate()
                                                                            .text_sm()
                                                                            .font_weight(
                                                                                FontWeight::MEDIUM,
                                                                            )
                                                                            .text_color(
                                                                                Palette::ink_primary(),
                                                                            )
                                                                            .child(
                                                                                entry.name.clone(),
                                                                            ),
                                                                    )
                                                                    .into_any_element()
                                                            } else {
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .h_flex()
                                                                    .items_center()
                                                                    .gap(px(8.0))
                                                                    .py(px(2.0))
                                                                    .child(
                                                                        Icon::new(IconName::File)
                                                                            .size(px(15.0))
                                                                            .flex_shrink_0()
                                                                            .text_color(
                                                                                Palette::ink_muted(),
                                                                            ),
                                                                    )
                                                                    .child(
                                                                        div()
                                                                            .flex_1()
                                                                            .min_w_0()
                                                                            .truncate()
                                                                            .text_sm()
                                                                            .text_color(
                                                                                Palette::ink_primary(),
                                                                            )
                                                                            .child(
                                                                                entry.name.clone(),
                                                                            ),
                                                                    )
                                                                    .into_any_element()
                                                            })
                                                            .when(entry.is_exported, |el| {
                                                                el.child(status_pill(
                                                                    "Shared",
                                                                    Palette::fresh_bg(),
                                                                    Palette::fresh_border(),
                                                                    Palette::fresh_ink(),
                                                                ))
                                                            }),
                                                    )
                                                    // Size cell
                                                    .child(
                                                        div()
                                                            .w(px(76.0))
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .font_family(MONO_FONT)
                                                            .text_color(Palette::ink_secondary())
                                                            .child(if entry.is_dir {
                                                                "—".to_string()
                                                            } else {
                                                                format_bytes(entry.size_bytes)
                                                            }),
                                                    )
                                                    // Modified cell
                                                    .child(
                                                        div()
                                                            .w(px(136.0))
                                                            .flex_shrink_0()
                                                            .text_xs()
                                                            .font_family(MONO_FONT)
                                                            .text_color(Palette::ink_muted())
                                                            .truncate()
                                                            .child(entry.modified_at.clone()),
                                                    )
                                                    // Actions cell
                                                    .child(
                                                        div()
                                                            .w(px(196.0))
                                                            .flex_shrink_0()
                                                            .h_flex()
                                                            .justify_end()
                                                            .gap(px(3.0))
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("fdl-{ix}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(IconName::ArrowDown)
                                                                .tooltip("Download to default folder")
                                                                .disabled(
                                                                    self.file_op_busy
                                                                        || self
                                                                            .state_load_error
                                                                            .is_some(),
                                                                )
                                                                .on_click(cx.listener(
                                                                    move |app, _, window, cx| {
                                                                        app.download_remote_entry(
                                                                            acc_id,
                                                                            entry_dl.clone(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("fshare-{ix}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(if entry.is_exported {
                                                                    IconName::Close
                                                                } else {
                                                                    IconName::Copy
                                                                })
                                                                .label(if entry.is_exported {
                                                                    "Unshare"
                                                                } else {
                                                                    "Link"
                                                                })
                                                                .tooltip(if entry.is_exported {
                                                                    "Revoke public link"
                                                                } else {
                                                                    "Create & copy public link"
                                                                })
                                                                .disabled(self.file_op_busy)
                                                                .on_click(cx.listener(
                                                                    move |app, _, _, cx| {
                                                                        let path = entry_share
                                                                            .path
                                                                            .clone();
                                                                        let exported =
                                                                            entry_share.is_exported;
                                                                        let dir = reload_dir.clone();
                                                                        app.spawn_remote_mutation(
                                                                            acc_id,
                                                                            dir,
                                                                            cx,
                                                                            move || async move {
                                                                                if exported {
                                                                                    mega_client::revoke_public_link(&path).await?;
                                                                                    Ok(UiEvent::ToastSuccess("Public share link revoked.".to_string()))
                                                                                } else {
                                                                                    let url = mega_client::export_public_link(&path).await?;
                                                                                    Ok(UiEvent::CopyAndToast {
                                                                                        text: url,
                                                                                        message: "Public link copied to clipboard.".to_string(),
                                                                                    })
                                                                                }
                                                                            },
                                                                        );
                                                                    },
                                                                )),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("fren-{ix}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .label("Rename")
                                                                .disabled(self.file_op_busy)
                                                                .on_click(cx.listener(
                                                                    move |app, _, window, cx| {
                                                                        app.open_rename_entry_dialog(
                                                                            acc_id,
                                                                            entry_ren.clone(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                            )
                                                            .child(
                                                                Button::new(SharedString::from(
                                                                    format!("fdel-{ix}"),
                                                                ))
                                                                .ghost()
                                                                .xsmall()
                                                                .text_color(Palette::danger_ink())
                                                                .icon(IconName::CircleX)
                                                                .tooltip("Delete permanently")
                                                                .disabled(self.file_op_busy)
                                                                .on_click(cx.listener(
                                                                    move |app, _, window, cx| {
                                                                        app.open_delete_entry_dialog(
                                                                            acc_id,
                                                                            entry_del.clone(),
                                                                            window,
                                                                            cx,
                                                                        );
                                                                    },
                                                                )),
                                                            ),
                                                    )
                                            },
                                        ))
                                    }),
                            ),
                    ),
            )
    }
}

#[cfg(windows)]
fn explorer_exe_path() -> std::path::PathBuf {
    let sys_root = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    sys_root.join("explorer.exe")
}

/// Validates a WinFsp local mount path before passing it to Windows Explorer.
/// Accepts drive roots (`Z:` -> `Z:\`) and existing local mount directories (`C:\...`).
fn resolve_openable_mount_path(local_path: &str) -> Option<String> {
    let trimmed = local_path.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.starts_with('/') {
        return None;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{trimmed}\\"));
    }
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let p = std::path::Path::new(trimmed);
        if p.is_dir() {
            return Some(trimmed.to_string());
        }
    }
    None
}
