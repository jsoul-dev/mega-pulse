use crate::mega_client::{self, FuseMountInfo};
use crate::state::AccountRecord;
use crate::ui::theme::{card, status_pill, Palette, MONO_FONT};
use crate::ui::{MegaManagerApp, UiEvent};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::switch::Switch;
use gpui_component::tooltip::Tooltip;
use gpui_component::{Disableable as _, IconName, Sizable as _, StyledExt as _};
use std::sync::Arc;

impl MegaManagerApp {
    /// Renders the WinFsp local drive mount control bar and active mount list inside `Files & Mount`.
    pub(super) fn render_mount_bar(
        &self,
        selected_account: Option<&AccountRecord>,
        is_connected: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected_account_id = selected_account.map(|a| a.id);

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
                        let desired_mount_name = compute_mount_name(
                            selected_account.map(|a| a.display_name()),
                            &self.browser_path,
                            &self.fuse_mounts,
                        );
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
                                                .on_click(cx.listener(|app, checked, _, cx| {
                                                    app.fuse_read_only = *checked;
                                                    cx.notify();
                                                })),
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
                                                crate::ui::remote_ops::verify_active_session_matches(
                                                    &expected_email,
                                                )
                                                .await
                                            {
                                                let _ = tx.send(UiEvent::FuseOpFinished);
                                                let _ = tx.send(UiEvent::ToastError(err.to_string()));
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
                                                    let mounts = mega_client::list_fuse_mounts()
                                                        .await
                                                        .unwrap_or_default();
                                                    let _ = tx.send(UiEvent::FuseMountsUpdated(mounts));
                                                    let msg = match drive {
                                                        Some(d) => format!(
                                                            "Mounted {remote_path} as '{mount_name}' on {d}."
                                                        ),
                                                        None => format!(
                                                            "Mounted {remote_path} as '{mount_name}'."
                                                        ),
                                                    };
                                                    let _ = tx.send(UiEvent::ToastSuccess(msg));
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
                                            let route_label =
                                                format!("{} → {}", m.local_path, m.remote_path);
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
                                            .on_click(cx.listener(move |app, _, window, cx| {
                                                app.open_unmount_dialog(
                                                    m_for_unmount.clone(),
                                                    window,
                                                    cx,
                                                );
                                            })),
                                        )
                                })
                        })),
                )
            })
    }
}

/// Computes a clean, unique WinFsp mount name for an account and remote path,
/// disambiguating collisions across all existing mounts (enabled or disabled).
pub(super) fn compute_mount_name(
    account_display_name: Option<&str>,
    browser_path: &str,
    existing_mounts: &[FuseMountInfo],
) -> String {
    let base_name = account_display_name
        .map(|display| {
            let base: String = display
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(18)
                .collect();
            let base = if base.is_empty() {
                "MEGA".to_string()
            } else {
                base
            };
            if browser_path == "/" {
                base
            } else {
                let sub: String = browser_path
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

    if !existing_mounts
        .iter()
        .any(|m| m.name.eq_ignore_ascii_case(&base_name))
    {
        return base_name;
    }

    let mut idx = 2u32;
    loop {
        let candidate = format!("{base_name}_{idx}");
        if !existing_mounts
            .iter()
            .any(|m| m.name.eq_ignore_ascii_case(&candidate))
        {
            return candidate;
        }
        idx += 1;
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
pub(super) fn resolve_openable_mount_path(local_path: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::{compute_mount_name, resolve_openable_mount_path};
    use crate::mega_client::FuseMountInfo;

    fn fake_mount(name: &str, remote: &str, enabled: bool) -> FuseMountInfo {
        FuseMountInfo {
            name: name.to_string(),
            local_path: "Z:".to_string(),
            remote_path: remote.to_string(),
            is_enabled: enabled,
            is_read_only: false,
        }
    }

    #[test]
    fn mount_name_disambiguates_collisions_and_non_ascii_subfolders() {
        let existing = vec![
            fake_mount("Main", "/", true),
            fake_mount("Main_Photos", "/Work/Photos", false),
        ];
        assert_eq!(compute_mount_name(Some("Main"), "/日本語", &existing), "Main_2");
        assert_eq!(
            compute_mount_name(Some("Main"), "/Personal/Photos", &existing),
            "Main_Photos_2"
        );
        assert_eq!(compute_mount_name(Some("Backups"), "/", &existing), "Backups");
    }

    #[test]
    fn resolve_openable_mount_path_allows_drives_and_rejects_flags() {
        assert_eq!(resolve_openable_mount_path("Z:").as_deref(), Some("Z:\\"));
        assert!(resolve_openable_mount_path("/select,C:\\Windows").is_none());
        assert!(resolve_openable_mount_path("-flag").is_none());
        assert!(resolve_openable_mount_path("Local WinFsp drive").is_none());
    }
}
