use super::*;
use desktop_core::{Credential, CredentialPrompt, Secret};

pub(super) struct CredentialDialog {
    prompt: CredentialPrompt,
    account: Entity<InputState>,
    password: Entity<InputState>,
    pub cancel: CancelToken,
    /// Whether to keep the credential in the platform store after this operation.
    pub remember: bool,
}

impl Shell {
    pub(super) fn update_credential_prompt(
        &mut self,
        cancel: &CancelToken,
        pending: Option<CredentialPrompt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .dialog
            .credential_dialog
            .as_ref()
            .map(|dialog| dialog.prompt.id)
            == pending.as_ref().map(|prompt| prompt.id)
        {
            return;
        }
        if self.dialog.credential_dialog.take().is_some()
            && self.overlay == Some(Overlay::Credentials)
        {
            self.dismiss(window, cx);
        }
        let Some(prompt) = pending else { return };
        if self.overlay.is_some() || self.quitting || cancel.is_cancelled() {
            return;
        }
        self.open(Overlay::Credentials, window, cx);
        let account = cx.new(|cx| InputState::new(window, cx).placeholder("Account"));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Password or access token")
        });
        if let Some(name) = &prompt.account {
            account.update(cx, |field, cx| field.set_value(name.clone(), window, cx));
        }
        let focus = if prompt.account.is_some() {
            &password
        } else {
            &account
        };
        window.focus(&focus.focus_handle(cx), cx);
        self.dialog.credential_dialog = Some(CredentialDialog {
            prompt,
            account,
            password,
            cancel: cancel.clone(),
            remember: false,
        });
        cx.notify();
    }

    pub(super) fn finish_credential_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dialog.credential_dialog.take().is_some()
            && self.overlay == Some(Overlay::Credentials)
        {
            self.dismiss(window, cx);
        }
    }

    pub(super) fn credential_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let Some(dialog) = &self.dialog.credential_dialog else {
            return div().into_any_element();
        };
        let remember = dialog.remember;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(crate::controls::hint(
                format!("Sign in to {}", dialog.prompt.endpoint),
                colors,
            ))
            .child(
                crate::controls::field("Username", colors).child(
                    crate::controls::text_input(&dialog.account, colors)
                        .aria_label("Account")
                        .disabled(dialog.prompt.account.is_some()),
                ),
            )
            .child(
                crate::controls::field("Password or personal access token", colors).child(
                    crate::controls::text_input(&dialog.password, colors)
                        .aria_label("Password or access token"),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(crate::controls::checkbox(
                        "credential-save",
                        "Save in Windows Credential Manager",
                        if remember {
                            Toggled::True
                        } else {
                            Toggled::False
                        },
                        !dialog.cancel.is_cancelled(),
                        colors,
                        cx.listener(|this, _, _, cx| {
                            if let Some(dialog) = this.dialog.credential_dialog.as_mut() {
                                dialog.remember = !dialog.remember;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(gpui::Text::new_inaccessible(
                        "Save in Windows Credential Manager".into(),
                    )),
            )
            .into_any_element()
    }

    /// Whether the sign-in dialog has an account and secret to submit.
    pub(super) fn credentials_ready(&self, cx: &App) -> bool {
        self.dialog
            .credential_dialog
            .as_ref()
            .is_some_and(|dialog| {
                !dialog.account.read(cx).value().trim().is_empty()
                    && !dialog.password.read(cx).value().is_empty()
                    && !dialog.cancel.is_cancelled()
            })
    }

    pub(super) fn submit_credentials(
        &mut self,
        remember: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &self.dialog.credential_dialog else {
            return;
        };
        let credential = Credential {
            account: dialog.account.read(cx).value().to_string(),
            password: Secret::new(dialog.password.read(cx).value().as_bytes().to_vec()),
            remember,
        };
        if dialog
            .cancel
            .credentials()
            .is_some_and(|interaction| interaction.submit(dialog.prompt.id, credential))
        {
            self.finish_credential_prompt(window, cx);
        }
        cx.notify();
    }
}
