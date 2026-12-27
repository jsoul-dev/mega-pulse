use crate::backup;
use crate::mega_client::{self, FuseMountInfo, RemoteEntry};
use crate::state::{is_valid_email, AccountRecord, ScheduledJob};
use crate::totp;
use crate::ui::theme::{error_callout, field_row, Palette};
use crate::ui::{MegaManagerApp, ToastKind, UiEvent};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::button::ButtonVariant;
use gpui_component::dialog::DialogButtonProps;
use gpui_component::input::{Input, InputState};
use gpui_component::switch::Switch;
use gpui_component::{StyledExt as _, WindowExt as _};
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use uuid::Uuid;
use zeroize::Zeroizing;

impl MegaManagerApp {
    /// Warns the user before switching MEGAcmd sessions or logging out while a WinFsp mount is active.
    pub fn guard_session_switch<F>(
        &mut self,
        action_label: &'static str,
        proceed: F,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        F: Fn(&mut MegaManagerApp, &mut Window, &mut Context<MegaManagerApp>) + 'static,
    {
        if !self.has_active_fuse_mounts() {
            proceed(self, window, cx);
            return;
        }
        // Bring MegaPulse forward if hidden in the tray so the confirmation dialog is visible.
        self.tray.show_main_window();
        window.activate_window();
        let mount_names = self
            .fuse_mounts
            .iter()
            .filter(|m| m.is_enabled)
            .map(|m| m.name.clone())
            .collect::<Vec<_>>()
            .join(", ");
        let proceed = Arc::new(proceed);
        let view = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            let proceed = Arc::clone(&proceed);
            dialog
                .title("Active WinFsp Mount Warning")
                .confirm()
                .w(px(460.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(10.0))
                        .text_sm()
                        .text_color(Palette::ink_secondary())
                        .child(format!(
                            "Active MEGA WinFsp mount(s) detected: {mount_names}."
                        ))
                        .child(
                            "MEGAcmd only supports one logged-in session at a time. Continuing will log out the current session, unmount those drives, and discard any unfinished deferred uploads.",
                        ),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(action_label)
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Keep Mounted"),
                )
                .on_ok(move |_, window, cx| {
                    view.update(cx, |app, cx| {
                        proceed(app, window, cx);
                    });
                    true
                })
        });
    }

    pub fn open_account_dialog(
        &mut self,
        editing: Option<AccountRecord>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state_load_error.is_some() {
            self.push_toast(
                ToastKind::Error,
                "Edits are paused because state.json could not be loaded.",
                cx,
            );
            return;
        }

        let is_edit = editing.is_some();
        let edit_id = editing.as_ref().map(|a| a.id);
        let has_existing_totp = editing.as_ref().is_some_and(|a| a.has_totp_secret);

        let email_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("you@example.com");
            if let Some(ref a) = editing {
                st.set_value(a.email.clone(), window, cx);
            }
            st
        });
        let label_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("Personal, Backups, Archive…");
            if let Some(ref a) = editing {
                st.set_value(a.label.clone(), window, cx);
            }
            st
        });
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if is_edit {
                    "Leave blank to keep saved password"
                } else {
                    "MEGA account password"
                })
                .masked(true)
        });
        let totp_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(if has_existing_totp {
                    "Leave blank to keep saved TOTP secret"
                } else {
                    "Optional Base32 secret or otpauth:// URI"
                })
                .masked(true)
        });
        let folder_input = cx.new(|cx| {
            let mut st =
                InputState::new(window, cx).placeholder(crate::state::DEFAULT_MAINTENANCE_FOLDER);
            let val = editing
                .as_ref()
                .map(|a| a.effective_folder().to_string())
                .unwrap_or_else(|| crate::state::DEFAULT_MAINTENANCE_FOLDER.to_string());
            st.set_value(val, window, cx);
            st
        });
        let warn_days_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("30");
            let val = editing
                .as_ref()
                .map(|a| a.inactivity_warning_days.to_string())
                .unwrap_or_else(|| "30".to_string());
            st.set_value(val, window, cx);
            st
        });

        let clear_totp_state: Entity<bool> = cx.new(|_| false);
        let modal_error: Entity<Option<String>> = cx.new(|_| None);

        // Autofocus primary input when dialog opens.
        email_input.update(cx, |s, cx| s.focus(window, cx));

        let view = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let view = view.clone();
            let email_in = email_input.clone();
            let label_in = label_input.clone();
            let pass_in = password_input.clone();
            let totp_in = totp_input.clone();
            let folder_in = folder_input.clone();
            let warn_in = warn_days_input.clone();
            let clear_sw_state = clear_totp_state.clone();
            let err_state = modal_error.clone();

            let pass_close = password_input.clone();
            let totp_close = totp_input.clone();
            let clear_checked = *clear_totp_state.read(cx);
            let current_err = modal_error.read(cx).clone();

            dialog
                .title(if is_edit {
                    "Edit MEGA Account"
                } else {
                    "Add MEGA Account"
                })
                .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
                .w(px(500.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(12.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(field_row("Email Address", Input::new(&email_input)))
                        .child(field_row("Display Label (optional)", Input::new(&label_input)))
                        .child(field_row(
                            if is_edit {
                                "Password (optional to update)"
                            } else {
                                "Password (saved in Windows Credential Manager)"
                            },
                            Input::new(&password_input).mask_toggle(),
                        ))
                        .child(field_row(
                            "2FA TOTP Secret (optional)",
                            Input::new(&totp_input).mask_toggle(),
                        ))
                        .when(has_existing_totp, |el| {
                            let clear_toggle_sw = clear_totp_state.clone();
                            let clear_toggle_row = clear_totp_state.clone();
                            el.child(
                                div()
                                    .id("clear-totp-row")
                                    .h_flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.0))
                                    .py(px(2.0))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        clear_toggle_row.update(cx, |v, cx| {
                                            *v = !*v;
                                            cx.notify();
                                        });
                                    })
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_sm()
                                            .text_color(Palette::ink_primary())
                                            .child("Remove saved TOTP secret"),
                                    )
                                    .child(
                                        div().flex_shrink_0().child(
                                            Switch::new("clear-totp-sw")
                                                .checked(clear_checked)
                                                .on_click(move |checked, _, cx| {
                                                    clear_toggle_sw.update(cx, |v, cx| {
                                                        *v = *checked;
                                                        cx.notify();
                                                    });
                                                }),
                                        ),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .h_flex()
                                .gap(px(12.0))
                                .child(
                                    field_row("Maintenance Folder", Input::new(&folder_input))
                                        .flex_1(),
                                )
                                .child(
                                    field_row("Warn After (days)", Input::new(&warn_days_input))
                                        .w(px(136.0)),
                                ),
                        ),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(if is_edit { "Save Changes" } else { "Add Account" })
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Cancel"),
                )
                .on_close(move |_, window, cx| {
                    // Always scrub interactive secrets from GPUI input entities on save, cancel, or close.
                    pass_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    totp_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                })
                .on_ok(move |_, window, cx| {
                    let set_err = |msg: String, cx: &mut App| {
                        err_state.update(cx, |e, cx| {
                            *e = Some(msg);
                            cx.notify();
                        });
                    };

                    let email = email_in.read(cx).value().trim().to_string();
                    let label = label_in.read(cx).value().trim().to_string();
                    let password = Zeroizing::new(pass_in.read(cx).value().to_string());
                    let totp_raw = Zeroizing::new(totp_in.read(cx).value().trim().to_string());
                    let clear_totp = is_edit && *clear_sw_state.read(cx);
                    let folder_raw = folder_in.read(cx).value().trim().to_string();
                    let warn_raw = warn_in.read(cx).value().trim().to_string();

                    if !is_valid_email(&email) {
                        set_err("Enter a valid email address (cannot start with '-').".to_string(), cx);
                        return false;
                    }
                    if !is_edit && password.is_empty() {
                        set_err("Password is required for new accounts.".to_string(), cx);
                        return false;
                    }
                    let normalized_folder = match mega_client::normalize_remote_folder(&folder_raw) {
                        Ok(f) => f.trim_start_matches('/').to_string(),
                        Err(err) => {
                            set_err(err.to_string(), cx);
                            return false;
                        }
                    };
                    let warn_days = match warn_raw.parse::<u32>() {
                        Ok(d) if (1..=365).contains(&d) => d,
                        _ => {
                            set_err("Warn After (days) must be a number between 1 and 365.".to_string(), cx);
                            return false;
                        }
                    };
                    if !clear_totp && !totp_raw.is_empty() {
                        if let Err(err) = totp::validate_totp_secret(&totp_raw) {
                            set_err(err.to_string(), cx);
                            return false;
                        }
                    }

                    let res = view.update(cx, |app, cx| {
                        app.commit_account_save(
                            edit_id,
                            email,
                            label,
                            password,
                            totp_raw,
                            clear_totp,
                            normalized_folder,
                            warn_days,
                            window,
                            cx,
                        )
                    });
                    match res {
                        Ok(()) => {
                            err_state.update(cx, |e, cx| {
                                *e = None;
                                cx.notify();
                            });
                            true
                        }
                        Err(msg) => {
                            set_err(msg, cx);
                            false
                        }
                    }
                })
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn commit_account_save(
        &mut self,
        edit_id: Option<Uuid>,
        email: String,
        label: String,
        password: Zeroizing<String>,
        totp_raw: Zeroizing<String>,
        clear_totp: bool,
        folder: String,
        warn_days: u32,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.state_load_error.is_some() {
            return Err("Edits are paused because state.json could not be loaded.".to_string());
        }
        if self.state.has_email(&email, edit_id) {
            return Err(format!("An account for {email} already exists."));
        }

        match edit_id {
            Some(id) => {
                let prev_pw = self.secrets.get_password(id).ok().flatten();
                let prev_totp = self.secrets.get_totp_secret(id).ok().flatten();
                let mut pw_changed = false;
                let mut totp_changed = false;

                if !password.is_empty() {
                    if let Err(err) = self.secrets.set_password(id, &password) {
                        return Err(format!("Failed to save password in Credential Manager: {err}"));
                    }
                    pw_changed = true;
                }

                let totp_res = if clear_totp {
                    totp_changed = true;
                    self.secrets.delete_totp_secret(id)
                } else if !totp_raw.is_empty() {
                    totp_changed = true;
                    self.secrets.set_totp_secret(id, &totp_raw)
                } else {
                    Ok(())
                };

                if let Err(err) = totp_res {
                    // Roll back password if we already mutated it before TOTP failed.
                    if pw_changed {
                        if let Some(prev) = prev_pw {
                            let _ = self.secrets.set_password(id, &prev);
                        } else {
                            let _ = self.secrets.delete_password(id);
                        }
                    }
                    return Err(format!("Failed to update TOTP in Credential Manager: {err}"));
                }

                let update_res = self.store.update(|s| {
                    if let Some(a) = s.find_account_mut(id) {
                        a.email = email;
                        a.label = label;
                        a.maintenance_folder = folder;
                        a.inactivity_warning_days = warn_days;
                        if clear_totp {
                            a.has_totp_secret = false;
                        } else if !totp_raw.is_empty() {
                            a.has_totp_secret = true;
                        }
                    }
                    Ok(())
                });

                match update_res {
                    Ok((fresh, ())) => {
                        self.state = fresh;
                        self.push_toast(ToastKind::Success, "Account updated.", cx);
                        cx.notify();
                        Ok(())
                    }
                    Err(err) => {
                        if pw_changed {
                            if let Some(prev) = prev_pw {
                                let _ = self.secrets.set_password(id, &prev);
                            } else {
                                let _ = self.secrets.delete_password(id);
                            }
                        }
                        if totp_changed {
                            if let Some(prev) = prev_totp {
                                let _ = self.secrets.set_totp_secret(id, &prev);
                            } else {
                                let _ = self.secrets.delete_totp_secret(id);
                            }
                        }
                        Err(format!("Could not save state.json: {err}"))
                    }
                }
            }
            None => {
                let mut acc = AccountRecord::new(email, label, !totp_raw.is_empty());
                acc.maintenance_folder = folder;
                acc.inactivity_warning_days = warn_days;
                let id = acc.id;

                if let Err(err) = self.secrets.set_password(id, &password) {
                    return Err(format!("Failed to save password in Credential Manager: {err}"));
                }
                if !totp_raw.is_empty() {
                    if let Err(err) = self.secrets.set_totp_secret(id, &totp_raw) {
                        let _ = self.secrets.delete_password(id);
                        return Err(format!("Failed to save TOTP secret in Credential Manager: {err}"));
                    }
                }

                match self.store.update(|s| {
                    s.accounts.push(acc);
                    Ok(())
                }) {
                    Ok((fresh, ())) => {
                        self.state = fresh;
                        if self.browser_account_id.is_none() {
                            self.browser_account_id = Some(id);
                        }
                        if self.new_job_account_id.is_none() {
                            self.new_job_account_id = Some(id);
                        }
                        self.push_toast(
                            ToastKind::Success,
                            "Account saved in Windows Credential Manager.",
                            cx,
                        );
                        cx.notify();
                        Ok(())
                    }
                    Err(err) => {
                        let _ = self.secrets.delete_all_for_account(id);
                        Err(format!("Could not save state.json: {err}"))
                    }
                }
            }
        }
    }

    pub fn open_delete_account_dialog(
        &mut self,
        account: AccountRecord,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().clone();
        let name = account.display_name().to_string();
        let email = account.email.clone();
        let id = account.id;
        let active_mount_count = if self.active_session_account == Some(id) {
            self.fuse_mounts.iter().filter(|m| m.is_enabled).count()
        } else {
            0
        };

        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            let email_for_logout = email.clone();
            dialog
                .title("Remove MEGA Account?")
                .confirm()
                .w(px(450.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(8.0))
                        .text_sm()
                        .text_color(Palette::ink_secondary())
                        .child(format!(
                            "Remove '{name}' ({email}) from MEGA Pulse? Its saved password and TOTP secret will be deleted from Windows Credential Manager."
                        ))
                        .when(active_mount_count > 0, |el| {
                            el.child(error_callout(format!(
                                "This account currently has {active_mount_count} active WinFsp mount(s). Removing it will log out MEGAcmd, unmount those drives, and discard any pending local uploads."
                            )))
                        })
                        .child("Your remote MEGA.nz account and cloud files are not affected."),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(if active_mount_count > 0 {
                            "Unmount & Remove Account"
                        } else {
                            "Remove Account"
                        })
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, window, cx| {
                    let email_for_logout = email_for_logout.clone();
                    view.update(cx, |app, cx| {
                        let vault_err = app.secrets.delete_all_for_account(id).err();
                        if app
                            .update_state(window, cx, |s| {
                                s.remove_account(id);
                                Ok(())
                            })
                            .is_some()
                        {
                            if app.browser_account_id == Some(id) {
                                app.browser_account_id = app.state.accounts.first().map(|a| a.id);
                                app.browser_path = "/".to_string();
                                app.browser_entries.clear();
                                app.browser_loaded_for = None;
                                app.browser_error = None;
                            }
                            if app.active_session_account == Some(id) {
                                app.active_session_account = None;
                                app.browser_loaded_for = None;
                                app.fuse_mounts.clear();
                                let lock = Arc::clone(&app.mega_op_lock);
                                let expected_email = email_for_logout.clone();
                                app.rt.spawn(async move {
                                    let _guard = lock.lock().await;
                                    // Verify the active session still belongs to the deleted account
                                    // before logging out so a queued switch to another account is untouched.
                                    if mega_client::is_active_session_for(&expected_email).await {
                                        let _ = mega_client::logout_session().await;
                                    }
                                });
                            }
                            if app.new_job_account_id == Some(id) {
                                app.new_job_account_id = app.state.accounts.first().map(|a| a.id);
                            }
                            if let Some(err) = vault_err {
                                app.push_toast(
                                    ToastKind::Warning,
                                    format!(
                                        "Account removed from list, but Windows Credential Manager cleanup returned: {err}"
                                    ),
                                    cx,
                                );
                            } else {
                                app.push_toast(
                                    ToastKind::Info,
                                    "Account and saved credentials removed.",
                                    cx,
                                );
                            }
                        }
                    });
                    true
                })
        });
    }

    pub fn open_mfa_dialog(
        &mut self,
        email: String,
        tx: oneshot::Sender<Option<Zeroizing<String>>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let code_input = cx.new(|cx| InputState::new(window, cx).placeholder("123456"));
        code_input.update(cx, |s, cx| s.focus(window, cx));
        let modal_error: Entity<Option<String>> = cx.new(|_| None);
        let tx_cell = Arc::new(Mutex::new(Some(tx)));

        window.open_dialog(cx, move |dialog, _, cx| {
            let code_in = code_input.clone();
            let code_close = code_input.clone();
            let err_state = modal_error.clone();
            let current_err = modal_error.read(cx).clone();
            let tx_ok = Arc::clone(&tx_cell);
            let tx_cancel = Arc::clone(&tx_cell);
            let tx_close = Arc::clone(&tx_cell);

            dialog
                .title("Two-Factor Authentication Required")
                .confirm()
                .w(px(420.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(10.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(
                            div()
                                .text_sm()
                                .text_color(Palette::ink_secondary())
                                .child(format!(
                                    "Enter the 6-digit authenticator code for {email}:"
                                )),
                        )
                        .child(Input::new(&code_input)),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Verify & Continue")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Skip Account"),
                )
                .on_ok(move |_, _, cx| {
                    let raw = code_in.read(cx).value().trim().to_string();
                    if raw.len() != 6 || !raw.chars().all(|c| c.is_ascii_digit()) {
                        err_state.update(cx, |e, cx| {
                            *e = Some("Enter a 6-digit numeric code.".to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    if let Some(sender) = tx_ok.lock().ok().and_then(|mut g| g.take()) {
                        let _ = sender.send(Some(Zeroizing::new(raw)));
                    }
                    true
                })
                .on_cancel(move |_, _, _| {
                    if let Some(sender) = tx_cancel.lock().ok().and_then(|mut g| g.take()) {
                        let _ = sender.send(None);
                    }
                    true
                })
                .on_close(move |_, window, cx| {
                    code_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    if let Some(sender) = tx_close.lock().ok().and_then(|mut g| g.take()) {
                        let _ = sender.send(None);
                    }
                })
        });
    }

    pub fn open_new_folder_dialog(
        &mut self,
        account_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder("New folder name"));
        name_input.update(cx, |s, cx| s.focus(window, cx));
        let modal_error: Entity<Option<String>> = cx.new(|_| None);
        let parent_dir = self.browser_path.clone();
        let view = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let name_in = name_input.clone();
            let err_state = modal_error.clone();
            let current_err = modal_error.read(cx).clone();
            let parent_dir = parent_dir.clone();
            let view = view.clone();

            dialog
                .title("Create Remote Folder")
                .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
                .w(px(420.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(10.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(field_row("Folder Name", Input::new(&name_input))),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Create Folder")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    let name = name_in.read(cx).value().trim().to_string();
                    if name.is_empty()
                        || name == "."
                        || name == ".."
                        || name.contains('/')
                        || name.contains('\\')
                    {
                        err_state.update(cx, |e, cx| {
                            *e = Some("Enter a valid folder name (no slashes or '..').".to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    let target = if parent_dir == "/" {
                        format!("/{name}")
                    } else {
                        format!("{}/{name}", parent_dir.trim_end_matches('/'))
                    };
                    if let Err(err) = mega_client::validate_remote_path(&target) {
                        err_state.update(cx, |e, cx| {
                            *e = Some(err.to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    let reload_dir = parent_dir.clone();
                    view.update(cx, |app, cx| {
                        app.spawn_remote_mutation(account_id, reload_dir, cx, move || async move {
                            mega_client::create_remote_folder(&target).await?;
                            Ok(UiEvent::ToastSuccess(format!("Created folder '{name}'")))
                        });
                    });
                    true
                })
        });
    }

    pub fn open_rename_entry_dialog(
        &mut self,
        account_id: Uuid,
        entry: RemoteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("New name");
            st.set_value(entry.name.clone(), window, cx);
            st
        });
        name_input.update(cx, |s, cx| s.focus(window, cx));
        let modal_error: Entity<Option<String>> = cx.new(|_| None);
        let parent_dir = self.browser_path.clone();
        let src_path = entry.path.clone();
        let view = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _, cx| {
            let name_in = name_input.clone();
            let err_state = modal_error.clone();
            let current_err = modal_error.read(cx).clone();
            let parent_dir = parent_dir.clone();
            let src_path = src_path.clone();
            let view = view.clone();

            dialog
                .title("Rename Remote Item")
                .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
                .w(px(420.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(10.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(field_row("New Name", Input::new(&name_input))),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Rename")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    let new_name = name_in.read(cx).value().trim().to_string();
                    if new_name.is_empty()
                        || new_name == "."
                        || new_name == ".."
                        || new_name.contains('/')
                        || new_name.contains('\\')
                    {
                        err_state.update(cx, |e, cx| {
                            *e = Some("Enter a valid name (no slashes or '..').".to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    let dst_path = if parent_dir == "/" {
                        format!("/{new_name}")
                    } else {
                        format!("{}/{new_name}", parent_dir.trim_end_matches('/'))
                    };
                    if let Err(err) = mega_client::validate_remote_path(&dst_path) {
                        err_state.update(cx, |e, cx| {
                            *e = Some(err.to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    let reload_dir = parent_dir.clone();
                    let src_move = src_path.clone();
                    view.update(cx, |app, cx| {
                        app.spawn_remote_mutation(account_id, reload_dir, cx, move || async move {
                            mega_client::rename_or_move_remote(&src_move, &dst_path).await?;
                            Ok(UiEvent::ToastSuccess(format!("Renamed to '{new_name}'")))
                        });
                    });
                    true
                })
        });
    }

    pub fn open_delete_entry_dialog(
        &mut self,
        account_id: Uuid,
        entry: RemoteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let parent_dir = self.browser_path.clone();
        let view = cx.entity().clone();

        window.open_dialog(cx, move |dialog, _, _| {
            let entry = entry.clone();
            let parent_dir = parent_dir.clone();
            let view = view.clone();
            dialog
                .title("Permanently Delete from MEGA?")
                .confirm()
                .w(px(440.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(8.0))
                        .text_sm()
                        .text_color(Palette::ink_secondary())
                        .child(format!(
                            "Permanently delete '{}' ({})?",
                            entry.name, entry.path
                        ))
                        .child("This uses `rm -f` and bypasses MEGA's Rubbish Bin. This cannot be undone."),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete Permanently")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    let del_path = entry.path.clone();
                    let del_name = entry.name.clone();
                    let is_dir = entry.is_dir;
                    let reload_dir = parent_dir.clone();
                    view.update(cx, |app, cx| {
                        app.spawn_remote_mutation(account_id, reload_dir, cx, move || async move {
                            mega_client::delete_remote_path(&del_path, is_dir).await?;
                            Ok(UiEvent::ToastSuccess(format!("Deleted '{del_name}'")))
                        });
                    });
                    true
                })
        });
    }

    pub fn open_unmount_dialog(
        &mut self,
        mount: FuseMountInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let mount_name = mount.name.clone();
            let mount_local = mount.local_path.clone();
            let view = view.clone();
            dialog
                .title("Unmount WinFsp Drive?")
                .confirm()
                .w(px(430.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(8.0))
                        .text_sm()
                        .text_color(Palette::ink_secondary())
                        .child(format!("Unmount '{mount_name}' ({mount_local})?"))
                        .child("Close any open files on this drive first so unfinished deferred writes are not lost."),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Unmount Drive")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    let name = mount_name.clone();
                    view.update(cx, |app, cx| {
                        if app.fuse_busy {
                            return;
                        }
                        app.fuse_busy = true;
                        let lock = Arc::clone(&app.mega_op_lock);
                        let tx = app.event_tx.clone();
                        app.rt.spawn(async move {
                            let _guard = lock.lock().await;
                            match mega_client::remove_fuse_mount(&name).await {
                                Ok(()) => {
                                    let mounts = mega_client::list_fuse_mounts()
                                        .await
                                        .unwrap_or_default();
                                    let _ = tx.send(UiEvent::FuseMountsUpdated(mounts));
                                    let _ = tx.send(UiEvent::ToastSuccess(format!(
                                        "Unmounted '{name}'."
                                    )));
                                }
                                Err(err) => {
                                    let _ = tx.send(UiEvent::FuseOpFinished);
                                    let _ = tx.send(UiEvent::ToastError(err.to_string()));
                                }
                            }
                        });
                        cx.notify();
                    });
                    true
                })
        });
    }

    pub fn open_delete_job_dialog(
        &mut self,
        job: ScheduledJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().clone();
        let job_id = job.id;
        let job_name = job.name.clone();

        window.open_dialog(cx, move |dialog, _, _| {
            let view = view.clone();
            dialog
                .title("Delete Scheduled Job?")
                .confirm()
                .w(px(410.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(Palette::ink_secondary())
                        .child(format!(
                            "Remove scheduled job '{job_name}'? Future automated runs for this job will stop."
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete Job")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, window, cx| {
                    view.update(cx, |app, cx| {
                        if app
                            .update_state(window, cx, |s| {
                                s.jobs.retain(|j| j.id != job_id);
                                Ok(())
                            })
                            .is_some()
                        {
                            app.push_toast(ToastKind::Info, "Deleted scheduled job.", cx);
                        }
                    });
                    true
                })
        });
    }

    /// Export accounts & config as either an Argon2id + AES-256-GCM encrypted `.megapulse` vault
    /// (default) or a non-secret config-only JSON file.
    pub fn open_export_backup_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let encrypt_state: Entity<bool> = cx.new(|_| true);
        let pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Strong passphrase (min 12 characters)")
                .masked(true)
        });
        let confirm_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Confirm passphrase")
                .masked(true)
        });
        let modal_error: Entity<Option<String>> = cx.new(|_| None);
        pass_input.update(cx, |s, cx| s.focus(window, cx));

        let view = cx.entity().clone();
        window.open_dialog(cx, move |dialog, _, cx| {
            let view = view.clone();
            let enc_sw = encrypt_state.clone();
            let enc_ok = encrypt_state.clone();
            let pass_in = pass_input.clone();
            let conf_in = confirm_input.clone();
            let pass_close = pass_input.clone();
            let conf_close = confirm_input.clone();
            let err_sw = modal_error.clone();
            let err_state = modal_error.clone();
            let current_err = modal_error.read(cx).clone();
            let encrypted = *encrypt_state.read(cx);
            let enc_row = enc_sw.clone();
            let err_row = err_sw.clone();

            dialog
                .title("Export Accounts & Configuration")
                .footer(|ok, cancel, window, cx| vec![cancel(window, cx), ok(window, cx)])
                .w(px(480.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(12.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(
                            div()
                                .id("exp-enc-row")
                                .h_flex()
                                .items_center()
                                .justify_between()
                                .gap(px(12.0))
                                .py(px(2.0))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                    err_row.update(cx, |e, _| {
                                        *e = None;
                                    });
                                    enc_row.update(cx, |v, cx| {
                                        *v = !*v;
                                        cx.notify();
                                    });
                                })
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .text_color(Palette::ink_primary())
                                        .child("Encrypt with passphrase (include passwords & 2FA secrets)"),
                                )
                                .child(
                                    div().flex_shrink_0().child(
                                        Switch::new("exp-enc-sw")
                                            .checked(encrypted)
                                            .on_click(move |checked, _, cx| {
                                                err_sw.update(cx, |e, _| {
                                                    *e = None;
                                                });
                                                enc_sw.update(cx, |v, cx| {
                                                    *v = *checked;
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                                ),
                        )
                        .when(encrypted, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(Palette::ink_secondary())
                                    .child(format!(
                                        "Encrypted with Argon2id (64 MiB) + AES-256-GCM. Use at least {} characters; zero plaintext credentials touch disk.",
                                        backup::MIN_PASSPHRASE_LEN
                                    )),
                            )
                            .child(field_row(
                                "Backup Passphrase",
                                Input::new(&pass_input).mask_toggle(),
                            ))
                            .child(field_row(
                                "Confirm Passphrase",
                                Input::new(&confirm_input).mask_toggle(),
                            ))
                        })
                        .when(!encrypted, |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(Palette::ink_secondary())
                                    .child("Config-only JSON: exports emails, labels, folders, jobs, and settings only. Passwords and 2FA secrets are excluded."),
                            )
                        }),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Choose Save Location…")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Cancel"),
                )
                .on_close(move |_, window, cx| {
                    pass_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    conf_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                })
                .on_ok(move |_, _, cx| {
                    let is_enc = *enc_ok.read(cx);
                    let pass = Zeroizing::new(pass_in.read(cx).value().to_string());
                    let conf = Zeroizing::new(conf_in.read(cx).value().to_string());

                    if is_enc {
                        if pass.chars().count() < backup::MIN_PASSPHRASE_LEN {
                            err_state.update(cx, |e, cx| {
                                *e = Some(format!(
                                    "Passphrase must be at least {} characters long.",
                                    backup::MIN_PASSPHRASE_LEN
                                ));
                                cx.notify();
                            });
                            return false;
                        }
                        if pass != conf {
                            err_state.update(cx, |e, cx| {
                                *e = Some("Passphrases do not match.".to_string());
                                cx.notify();
                            });
                            return false;
                        }
                    }

                    view.update(cx, |app, _cx| {
                        let state_snap = app.state.clone();
                        let secrets = Arc::clone(&app.secrets);
                        let tx = app.event_tx.clone();
                        let pass = pass.clone();

                        app.rt.spawn(async move {
                            let default_name = if is_enc {
                                "megapulse-vault.megapulse"
                            } else {
                                "megapulse-config.json"
                            };
                            let Some(handle) = rfd::AsyncFileDialog::new()
                                .set_title(if is_enc {
                                    "Save Encrypted MEGA Pulse Vault"
                                } else {
                                    "Save Config-Only Backup (No Passwords)"
                                })
                                .set_file_name(default_name)
                                .save_file()
                                .await
                            else {
                                return;
                            };
                            let path = handle.path().to_path_buf();
                            let _ = tx.send(UiEvent::BackupBusy(true));
                            let res = tokio::task::spawn_blocking(move || {
                                if is_enc {
                                    backup::export_encrypted_vault(
                                        &state_snap,
                                        secrets.as_ref(),
                                        &pass,
                                        &path,
                                    )
                                } else {
                                    backup::export_config_only(
                                        &state_snap,
                                        secrets.as_ref(),
                                        &path,
                                    )
                                }
                            })
                            .await;
                            let _ = tx.send(UiEvent::BackupBusy(false));

                            match res {
                                Ok(Ok(count)) => {
                                    let kind = if is_enc {
                                        "encrypted vault"
                                    } else {
                                        "config-only backup"
                                    };
                                    let _ = tx.send(UiEvent::ToastSuccess(format!(
                                        "Exported {count} account(s) to {kind}."
                                    )));
                                }
                                Ok(Err(err)) => {
                                    let _ = tx.send(UiEvent::ToastError(err.to_string()));
                                }
                                Err(err) => {
                                    let _ = tx.send(UiEvent::ToastError(format!(
                                        "Export task failed: {err}"
                                    )));
                                }
                            }
                        });
                    });
                    true
                })
        });
    }

    /// Prompts for the passphrase to decrypt and safely merge an encrypted `.megapulse` backup.
    pub fn open_import_passphrase_dialog(
        &mut self,
        path: std::path::PathBuf,
        initial_error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter backup passphrase")
                .masked(true)
        });
        let modal_error: Entity<Option<String>> = cx.new(|_| initial_error);
        pass_input.update(cx, |s, cx| s.focus(window, cx));

        let view = cx.entity().clone();
        let file_label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("vault.megapulse")
            .to_string();

        window.open_dialog(cx, move |dialog, _, cx| {
            let view = view.clone();
            let path = path.clone();
            let pass_in = pass_input.clone();
            let pass_close = pass_input.clone();
            let err_state = modal_error.clone();
            let current_err = modal_error.read(cx).clone();

            dialog
                .title("Decrypt MEGA Pulse Vault Backup")
                .confirm()
                .w(px(450.0))
                .child(
                    div()
                        .v_flex()
                        .gap(px(10.0))
                        .when_some(current_err, |el, msg| el.child(error_callout(msg)))
                        .child(
                            div()
                                .text_xs()
                                .text_color(Palette::ink_secondary())
                                .child(format!(
                                    "Enter the passphrase for '{file_label}'. Existing accounts with matching emails are preserved without overwriting."
                                )),
                        )
                        .child(field_row(
                            "Passphrase",
                            Input::new(&pass_input).mask_toggle(),
                        )),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Decrypt & Import")
                        .ok_variant(ButtonVariant::Primary)
                        .cancel_text("Cancel"),
                )
                .on_close(move |_, window, cx| {
                    pass_close.update(cx, |s, cx| s.set_value(String::new(), window, cx));
                })
                .on_ok(move |_, _, cx| {
                    let pass = Zeroizing::new(pass_in.read(cx).value().to_string());
                    if pass.is_empty() {
                        err_state.update(cx, |e, cx| {
                            *e = Some("Enter the backup passphrase.".to_string());
                            cx.notify();
                        });
                        return false;
                    }
                    let path_for_task = path.clone();
                    view.update(cx, |app, _cx| {
                        let store = app.store.clone();
                        let secrets = Arc::clone(&app.secrets);
                        let tx = app.event_tx.clone();
                        let pass = pass.clone();
                        let _ = tx.send(UiEvent::BackupBusy(true));
                        app.rt.spawn(async move {
                            let path_retry = path_for_task.clone();
                            let res = tokio::task::spawn_blocking(move || {
                                backup::import_backup_file(
                                    &path_for_task,
                                    Some(&pass),
                                    &store,
                                    secrets.as_ref(),
                                )
                            })
                            .await;
                            let _ = tx.send(UiEvent::BackupBusy(false));
                            match res {
                                Ok(Ok((fresh, summary))) => {
                                    let _ = tx.send(UiEvent::StateUpdated(fresh));
                                    let cred_note = if summary.included_secrets {
                                        "with encrypted credentials"
                                    } else {
                                        "config only"
                                    };
                                    let _ = tx.send(UiEvent::ToastSuccess(format!(
                                        "Imported {} account(s) & {} job(s) {cred_note} ({} existing skipped).",
                                        summary.imported_accounts,
                                        summary.imported_jobs,
                                        summary.skipped_existing
                                    )));
                                }
                                Ok(Err(err)) => {
                                    let msg = err.to_string();
                                    if msg.contains("Could not decrypt backup") {
                                        let _ = tx.send(UiEvent::PromptImportPassphrase {
                                            path: path_retry,
                                            error: Some(msg),
                                        });
                                    } else {
                                        let _ = tx.send(UiEvent::ToastError(msg));
                                    }
                                }
                                Err(err) => {
                                    let _ = tx.send(UiEvent::ToastError(format!(
                                        "Import task failed: {err}"
                                    )));
                                }
                            }
                        });
                    });
                    true
                })
        });
    }
}
