use super::*;
use desktop_core::{CopilotConfiguration, Secret};
use std::path::PathBuf;

pub(super) struct CopilotSettings {
    account: Entity<InputState>,
    runtime: Entity<InputState>,
    model: Entity<InputState>,
    endpoint: Entity<InputState>,
    credential: Entity<InputState>,
    app_executable: Entity<InputState>,
    message: Option<String>,
    pub busy: bool,
}

impl CopilotSettings {
    pub fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            account: cx.new(|cx| {
                InputState::new(window, cx).placeholder("GitHub login or custom provider name")
            }),
            runtime: cx.new(|cx| {
                InputState::new(window, cx).placeholder("Absolute runtime executable path")
            }),
            model: cx.new(|cx| InputState::new(window, cx).placeholder("Model ID")),
            endpoint: cx.new(|cx| {
                InputState::new(window, cx).placeholder("HTTPS endpoint for a custom provider")
            }),
            credential: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Provider access token")
            }),
            app_executable: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Optional installed Copilot executable path")
            }),
            message: None,
            busy: false,
        }
    }

    pub fn clear_credential(&self, window: &mut Window, cx: &mut Context<Shell>) {
        self.credential
            .update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn load(
        &self,
        settings: Option<&CopilotConfiguration>,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        let account = settings.map_or("", |settings| settings.account.as_str());
        let runtime = settings
            .map(|settings| settings.runtime.to_string_lossy().into_owned())
            .unwrap_or_default();
        let model = settings
            .and_then(|settings| settings.model.as_deref())
            .unwrap_or("");
        let endpoint = settings
            .and_then(|settings| settings.endpoint.as_deref())
            .unwrap_or("");
        self.account.update(cx, |input, cx| {
            input.set_value(account.to_owned(), window, cx)
        });
        self.runtime
            .update(cx, |input, cx| input.set_value(runtime, window, cx));
        self.model.update(cx, |input, cx| {
            input.set_value(model.to_owned(), window, cx)
        });
        self.endpoint.update(cx, |input, cx| {
            input.set_value(endpoint.to_owned(), window, cx)
        });
        self.clear_credential(window, cx);
    }
}

impl Shell {
    pub(super) fn load_active_copilot_settings(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.settings.active_copilot_account.as_deref();
        let settings = self
            .settings
            .copilot_accounts
            .iter()
            .find(|entry| Some(entry.storage_key().as_str()) == active);
        self.copilot_settings.load(settings, window, cx);
        let app = self
            .settings
            .copilot_app_executable
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default();
        self.copilot_settings
            .app_executable
            .update(cx, |field, cx| field.set_value(app, window, cx));
    }

    fn open_in_copilot_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.copilot_settings.app_executable.read(cx).value();
        let path = (!value.trim().is_empty()).then(|| PathBuf::from(value.trim()));
        if path.as_ref().is_some_and(|path| !path.is_absolute()) {
            self.copilot_settings.message =
                Some("Enter the absolute installed Copilot executable path.".into());
            cx.notify();
            return;
        }
        self.settings.copilot_app_executable = path.clone();
        self.queue_save(window, cx);
        self.launch_external_tool(desktop_core::ToolLaunch::Copilot(path), window, cx);
    }

    fn save_copilot_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let fields = &self.copilot_settings;
        let text = |field: &Entity<InputState>| field.read(cx).value().trim().to_owned();
        let model = text(&fields.model);
        let endpoint = text(&fields.endpoint);
        let settings = CopilotConfiguration {
            account: text(&fields.account),
            runtime: PathBuf::from(text(&fields.runtime)),
            model: (!model.is_empty()).then_some(model),
            endpoint: (!endpoint.is_empty()).then_some(endpoint),
        };
        let value = fields.credential.read(cx).value();
        let credential = (!value.is_empty()).then(|| Secret::new(value.as_bytes().to_vec()));
        fields.clear_credential(window, cx);
        self.activate_copilot_settings(settings, credential, window, cx);
    }

    fn activate_copilot_settings(
        &mut self,
        settings: CopilotConfiguration,
        credential: Option<Secret>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = self.services.managed_copilot.clone() else {
            return;
        };
        if self.copilot_settings.busy {
            return;
        }
        let key = settings.storage_key();
        if self.settings.copilot_accounts.len() >= 8
            && !self
                .settings
                .copilot_accounts
                .iter()
                .any(|entry| entry.storage_key() == key)
        {
            self.copilot_settings.message =
                Some("Remove a saved provider before adding another.".into());
            cx.notify();
            return;
        }
        self.copilot_settings.busy = true;
        self.copilot_settings.message = None;
        let worker = cx.background_spawn(async move {
            let result = manager.configure(&settings, credential);
            (settings, result)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let (settings, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.copilot_settings.busy = false;
                match result {
                    Ok(source) => {
                        if let Some(old) = shell
                            .settings
                            .copilot_accounts
                            .iter_mut()
                            .find(|entry| entry.storage_key() == key)
                        {
                            *old = settings.clone();
                        } else {
                            shell.settings.copilot_accounts.push(settings.clone());
                        }
                        shell.settings.active_copilot_account = Some(key);
                        shell.copilot_settings.message = Some(format!("Using {}.", source.label()));
                        shell.services.assisted = Some(source);
                        shell.copilot_settings.load(Some(&settings), window, cx);
                        shell.queue_save(window, cx);
                    }
                    Err(error) => shell.copilot_settings.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn remove_copilot_settings(
        &mut self,
        settings: CopilotConfiguration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(manager) = self.services.managed_copilot.clone() else {
            return;
        };
        if self.copilot_settings.busy {
            return;
        }
        self.copilot_settings.busy = true;
        let key = settings.storage_key();
        let worker = cx.background_spawn(async move { manager.remove_credential(&settings) });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.copilot_settings.busy = false;
                match result {
                    Ok(()) => {
                        shell
                            .settings
                            .copilot_accounts
                            .retain(|entry| entry.storage_key() != key);
                        if shell.settings.active_copilot_account.as_deref() == Some(&key) {
                            if shell.services.assisted.as_ref().is_none_or(|source| {
                                shell
                                    .settings
                                    .always_use_copilot_for_conflicts(source.label())
                            }) {
                                shell.settings.copilot_conflict_account = None;
                                if let Some(saved) = &mut shell.saved_preferences {
                                    saved.copilot_conflict_account = None;
                                }
                            }
                            shell.settings.active_copilot_account = None;
                            shell.services.assisted = None;
                        }
                        shell.load_active_copilot_settings(window, cx);
                        shell.copilot_settings.message = Some("Removed the saved provider.".into());
                        shell.queue_save(window, cx);
                    }
                    Err(error) => shell.copilot_settings.message = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_copilot_quota(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source) = self
            .services
            .assisted
            .clone()
            .filter(|source| source.supports_quota())
        else {
            return;
        };
        if self.copilot_settings.busy {
            return;
        }
        self.copilot_settings.busy = true;
        self.copilot_settings.message = Some("Refreshing quota…".into());
        let worker = cx.background_spawn(async move {
            source.quota(&CancelToken::default()).map(|rows| {
                if rows.is_empty() {
                    "This account did not report quota.".into()
                } else {
                    rows.into_iter()
                        .map(|row| match row.remaining_percent {
                            Some(percent) => {
                                format!("{}: {percent}% remaining", row.category.replace('_', " "))
                            }
                            None => format!("{}: unlimited", row.category.replace('_', " ")),
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
            })
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                shell.copilot_settings.busy = false;
                shell.copilot_settings.message = Some(result.unwrap_or_else(|error| error));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn copilot_settings_actions(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let enabled = !self.copilot_settings.busy;
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .child(button(
                "open-copilot-web",
                "Open GitHub Copilot on the web",
                true,
                colors,
                cx.listener(|_, _, _, cx| cx.open_url("https://github.com/copilot")),
            ))
            .when(
                self.services
                    .assisted
                    .as_ref()
                    .is_some_and(|source| source.supports_quota()),
                |panel| {
                    panel.child(button(
                        "refresh-copilot-quota",
                        "Refresh Copilot quota",
                        enabled,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.refresh_copilot_quota(window, cx)),
                    ))
                },
            )
            .when(cfg!(windows), |panel| {
                panel.child(button(
                    "open-in-copilot-app",
                    "Open repository in Copilot app",
                    enabled && self.inspection().is_some(),
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_in_copilot_app(window, cx)),
                ))
            })
            .when_some(self.copilot_settings.message.clone(), |panel, message| {
                panel.child(text!(message))
            })
            .into_any_element()
    }

    pub(super) fn copilot_settings_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let fields = &self.copilot_settings;
        let enabled = !fields.busy;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when(self.services.managed_copilot.is_some(), |panel| {
                panel
                    .children(self.settings.copilot_accounts.iter().enumerate().map(
                        |(index, settings)| {
                            let entry = settings.clone();
                            let remove = settings.clone();
                            let active = self.settings.active_copilot_account.as_deref()
                                == Some(settings.storage_key().as_str());
                            let name = match &settings.endpoint {
                                Some(endpoint) => format!("{} ({endpoint})", settings.account),
                                None => format!("@{}", settings.account),
                            };
                            div()
                                .flex()
                                .gap_2()
                                .child(button(
                                    ("select-copilot", index),
                                    if active {
                                        format!("{name} (active)")
                                    } else {
                                        name.clone()
                                    },
                                    enabled,
                                    colors,
                                    cx.listener(move |shell, _, window, cx| {
                                        shell.activate_copilot_settings(
                                            entry.clone(),
                                            None,
                                            window,
                                            cx,
                                        )
                                    }),
                                ))
                                .child(button(
                                    ("remove-copilot", index),
                                    format!("Remove {name}"),
                                    enabled,
                                    colors,
                                    cx.listener(move |shell, _, window, cx| {
                                        shell.remove_copilot_settings(remove.clone(), window, cx)
                                    }),
                                ))
                        },
                    ))
                    .child(
                        crate::controls::text_input(&fields.account, colors)
                            .aria_label("Copilot account or custom provider name"),
                    )
                    .child(
                        crate::controls::text_input(&fields.runtime, colors)
                            .aria_label("Copilot runtime path"),
                    )
                    .child(
                        crate::controls::text_input(&fields.model, colors)
                            .aria_label("Copilot model ID"),
                    )
                    .child(
                        crate::controls::text_input(&fields.endpoint, colors)
                            .aria_label("Custom HTTPS inference endpoint"),
                    )
                    .child(
                        crate::controls::text_input(&fields.credential, colors)
                            .aria_label("Copilot credential"),
                    )
                    .child(button(
                        "save-copilot-settings",
                        "Save and use provider",
                        enabled,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.save_copilot_settings(window, cx)),
                    ))
            })
            .when(cfg!(windows), |panel| {
                panel.child(
                    crate::controls::text_input(&fields.app_executable, colors)
                        .aria_label("Installed Copilot app path"),
                )
            })
            .into_any_element()
    }
}
