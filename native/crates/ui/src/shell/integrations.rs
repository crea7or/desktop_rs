//! The editor and shell that repositories open in, and Options' Integrations tab
//! (`app/src/ui/preferences/integrations.tsx`).

use super::*;
use crate::controls::{button, hint, link_button, text_input};
use desktop_core::{ExternalTool, InstalledTools, TARGET_PATH, split_arguments};
use std::path::{Path, PathBuf};

const BAD_PROGRAM: &str = "This path does not appear to be a valid executable.";

/// A program given by path, as Options shows it while "Configure custom…" is chosen.
struct CustomFields {
    path: Entity<InputState>,
    arguments: Entity<InputState>,
    _subscriptions: [Subscription; 2],
}

impl CustomFields {
    fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let path = cx.new(|cx| InputState::new(window, cx).placeholder("Path to executable"));
        let arguments =
            cx.new(|cx| InputState::new(window, cx).placeholder("Command line arguments"));
        // What is wrong with a field shows as it is typed.
        let subscriptions = [&path, &arguments]
            .map(|field| cx.subscribe(field, |_, _, _: &InputEvent, cx| cx.notify()));
        Self {
            path,
            arguments,
            _subscriptions: subscriptions,
        }
    }
}

pub(super) struct Integrations {
    installed: InstalledTools,
    editor: CustomFields,
    shell: CustomFields,
    /// Save found the Copilot app's path invalid.
    app_invalid: bool,
}

impl Integrations {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            installed: InstalledTools::default(),
            editor: CustomFields::new(window, cx),
            shell: CustomFields::new(window, cx),
            app_invalid: false,
        }
    }
}

/// The settings behind one of the tab's two choices.
struct Choice {
    chosen: Key,
    custom: Key,
    path: Key,
    arguments: Key,
}

const EDITOR: Choice = Choice {
    chosen: Key::Editor,
    custom: Key::UseCustomEditor,
    path: Key::CustomEditor,
    arguments: Key::CustomEditorArguments,
};

const SHELL: Choice = Choice {
    chosen: Key::Shell,
    custom: Key::UseCustomShell,
    path: Key::CustomShell,
    arguments: Key::CustomShellArguments,
};

fn valid_program(path: &str) -> bool {
    let path = Path::new(path);
    path.is_absolute()
        && path.is_file()
        && (!cfg!(windows)
            || path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("exe")))
}

/// What is wrong with a custom program's arguments. Only an editor has to name what it opens:
/// a shell starts in the repository's folder.
fn arguments_error(choice: &Choice, text: &str) -> Option<&'static str> {
    match split_arguments(text) {
        None => Some("These arguments are not valid."),
        Some(arguments)
            if choice.chosen == Key::Editor
                && !arguments
                    .iter()
                    .any(|argument| argument.contains(TARGET_PATH)) =>
        {
            Some("Arguments must include the target path placeholder (%TARGET_PATH%).")
        }
        Some(_) => None,
    }
}

impl Shell {
    /// Looks for editors and shells in the background, at the start and whenever Options opens.
    pub(super) fn find_tools(&self, cx: &mut Context<Self>) {
        let Some(find) = self.services.tools.clone() else {
            return;
        };
        let worker = cx.background_spawn(async move { find() });
        cx.spawn(async move |weak, cx| {
            let installed = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                shell.integrations.installed = installed;
                cx.notify();
            });
        })
        .detach();
    }

    fn tool_text(&self, key: Key) -> String {
        match self.settings.value(key) {
            Value::Text(text) => text,
            _ => String::new(),
        }
    }

    fn installed_for(&self, choice: &Choice) -> &[ExternalTool] {
        if choice.chosen == Key::Editor {
            &self.integrations.installed.editors
        } else {
            &self.integrations.installed.shells
        }
    }

    /// With nothing installed to choose from, only a custom program is left.
    fn uses_custom(&self, choice: &Choice) -> bool {
        self.settings.value(choice.custom) == Value::Toggle(true)
            || self.installed_for(choice).is_empty()
    }

    fn tool(&self, choice: &Choice) -> Option<ExternalTool> {
        if self.uses_custom(choice) {
            let program = PathBuf::from(self.tool_text(choice.path));
            return program.is_absolute().then(|| ExternalTool {
                name: String::new(),
                program,
                arguments: split_arguments(&self.tool_text(choice.arguments)).unwrap_or_default(),
            });
        }
        // Desktop falls back to the first one when the chosen program is gone.
        let chosen = self.tool_text(choice.chosen);
        let installed = self.installed_for(choice);
        installed
            .iter()
            .find(|tool| tool.name == chosen)
            .or(installed.first())
            .cloned()
    }

    pub(super) fn editor(&self) -> Option<ExternalTool> {
        self.tool(&EDITOR)
    }

    pub(super) fn terminal(&self) -> Option<ExternalTool> {
        self.tool(&SHELL)
    }

    pub(super) fn editor_label(&self) -> SharedString {
        match self.editor() {
            Some(tool) if !tool.name.is_empty() => format!("Open in {}", tool.name).into(),
            _ => "Open in external editor".into(),
        }
    }

    pub(super) fn terminal_label(&self) -> SharedString {
        match self.terminal() {
            Some(tool) if !tool.name.is_empty() => format!("Open in {}", tool.name).into(),
            Some(_) => "Open in shell".into(),
            None if cfg!(windows) => "Open in Command Prompt".into(),
            None => "Open in shell".into(),
        }
    }

    /// Fills the tab's fields from the settings.
    pub(super) fn load_integrations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.integrations.app_invalid = false;
        for (fields, choice) in [
            (&self.integrations.editor, EDITOR),
            (&self.integrations.shell, SHELL),
        ] {
            for (field, key) in [
                (&fields.path, choice.path),
                (&fields.arguments, choice.arguments),
            ] {
                let text = self.tool_text(key);
                field.update(cx, |field, cx| field.set_value(text, window, cx));
            }
        }
    }

    /// Takes over what was typed in the tab, when Options is saved. As in Desktop, a custom
    /// program that isn't valid keeps its last valid value, while an invalid Copilot app path
    /// stops the save.
    pub(super) fn keep_integrations(&mut self, cx: &App) -> bool {
        if self.services.capabilities.external_tools {
            for (fields, choice) in [
                (&self.integrations.editor, EDITOR),
                (&self.integrations.shell, SHELL),
            ] {
                let path = fields.path.read(cx).value().trim().to_owned();
                let arguments = fields.arguments.read(cx).value().trim().to_owned();
                if path.is_empty() || valid_program(&path) {
                    self.settings.set(choice.path, Value::Text(path));
                }
                if arguments_error(&choice, &arguments).is_none() {
                    self.settings.set(choice.arguments, Value::Text(arguments));
                }
            }
        }
        if cfg!(windows) {
            let app = self.copilot_settings.app_executable.read(cx).value();
            let app = app.trim();
            self.integrations.app_invalid = !app.is_empty() && !valid_program(app);
            if self.integrations.app_invalid {
                return false;
            }
            self.settings.copilot_app_executable = (!app.is_empty()).then(|| app.into());
        }
        true
    }

    /// Picks an installed program by name; an empty name stands for the custom one.
    pub(super) fn choose_tool(
        &mut self,
        key: Key,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (choice, fields) = if key == Key::Editor {
            (EDITOR, &self.integrations.editor)
        } else {
            (SHELL, &self.integrations.shell)
        };
        let custom = value == Value::Text(String::new());
        if custom {
            let path = fields.path.focus_handle(cx);
            window.focus(&path, cx);
        } else {
            self.settings.set(key, value);
        }
        self.settings.set(choice.custom, Value::Toggle(custom));
    }

    fn choose_program(
        field: Entity<InputState>,
        title: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(title.into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let picked = picked.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if shell.overlay != Some(Overlay::Preferences) {
                    return;
                }
                match picked {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            let path = path.to_string_lossy().into_owned();
                            field.update(cx, |field, cx| field.set_value(path, window, cx));
                        }
                    }
                    Ok(Ok(None)) => {}
                    _ => shell.notice = Some("The file picker could not be opened.".into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// A labelled path field with Desktop's Choose… beside it.
    #[allow(clippy::too_many_arguments)]
    fn program_field(
        id: &'static str,
        label: &'static str,
        name: &'static str,
        title: &'static str,
        field: &Entity<InputState>,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let target = field.clone();
        crate::controls::field(label, colors).child(
            div()
                .flex()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(text_input(field, colors).aria_label(name)),
                )
                .child(
                    button(
                        id,
                        "Choose…",
                        true,
                        colors,
                        cx.listener(move |_, _, window, cx| {
                            Self::choose_program(target.clone(), title, window, cx)
                        }),
                    )
                    .flex_none(),
                ),
        )
    }

    fn tool_choice(
        &self,
        choice: &Choice,
        fields: &CustomFields,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let editor = choice.chosen == Key::Editor;
        let label = if editor { "External editor" } else { "Shell" };
        let custom = self.uses_custom(choice);
        let current = Value::Text(if custom {
            String::new()
        } else {
            self.tool(choice).map(|tool| tool.name).unwrap_or_default()
        });
        let choices = self
            .installed_for(choice)
            .iter()
            .map(|tool| (Value::Text(tool.name.clone()), tool.name.clone()))
            .chain([(
                Value::Text(String::new()),
                if editor {
                    "Configure custom editor…"
                } else {
                    "Configure custom shell…"
                }
                .to_owned(),
            )])
            .collect();
        let error = |message: &'static str| div().text_color(colors.alert).child(text!(message));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(super::views::preference_group_heading(
                if editor {
                    "editor-heading"
                } else {
                    "shell-heading"
                },
                label,
            ))
            .child(self.preference_select_box(
                choice.chosen,
                label,
                &current,
                choices,
                self.services.capabilities.external_tools,
                colors,
                cx,
            ))
            .when(custom, |panel| {
                let path = fields.path.read(cx).value();
                let path = path.trim();
                panel
                    .child(Self::program_field(
                        if editor {
                            "choose-editor"
                        } else {
                            "choose-shell"
                        },
                        "Path",
                        if editor { "Editor path" } else { "Shell path" },
                        if editor {
                            "Choose an editor"
                        } else {
                            "Choose a shell"
                        },
                        &fields.path,
                        colors,
                        cx,
                    ))
                    .when(!path.is_empty() && !valid_program(path), |panel| {
                        panel.child(error(BAD_PROGRAM))
                    })
                    .child(crate::controls::field("Arguments", colors).child(
                        text_input(&fields.arguments, colors).aria_label(if editor {
                            "Editor arguments"
                        } else {
                            "Shell arguments"
                        }),
                    ))
                    .children(
                        arguments_error(choice, &fields.arguments.read(cx).value()).map(error),
                    )
            })
            .when(
                editor
                    && self.services.capabilities.external_tools
                    && self.integrations.installed.editors.is_empty(),
                |panel| {
                    panel.child(
                        div()
                            .flex()
                            .gap_1()
                            .child(hint("No other editors found.", colors))
                            .child(link_button(
                                "install-editor",
                                "Install Visual Studio Code?",
                                true,
                                colors,
                                |_, _, cx| cx.open_url("https://code.visualstudio.com"),
                            )),
                    )
                },
            )
    }

    pub(super) fn integrations_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.tool_choice(&EDITOR, &self.integrations.editor, colors, cx))
            .child(self.tool_choice(&SHELL, &self.integrations.shell, colors, cx))
            .when(cfg!(windows), |panel| {
                panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(super::views::preference_group_heading(
                            "copilot-app-heading",
                            "GitHub Copilot",
                        ))
                        .child(text!(
                            "Experience agent-driven development built natively on GitHub."
                        ))
                        .child(div().flex().child(link_button(
                            "copilot-app-more",
                            "Learn more about GitHub Copilot",
                            true,
                            colors,
                            |_, _, cx| cx.open_url("https://gh.io/app"),
                        )))
                        .child(Self::program_field(
                            "choose-copilot-app",
                            "App location",
                            "GitHub Copilot app location",
                            "Choose GitHub Copilot",
                            &self.copilot_settings.app_executable,
                            colors,
                            cx,
                        ))
                        .when(self.integrations.app_invalid, |panel| {
                            panel.child(
                                div()
                                    .id("copilot-app-error")
                                    .role(Role::Alert)
                                    .text_color(colors.alert)
                                    .child(text!(BAD_PROGRAM)),
                            )
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn tool(name: &str) -> ExternalTool {
        ExternalTool {
            name: name.into(),
            program: std::env::current_exe().unwrap(),
            arguments: vec![TARGET_PATH.into()],
        }
    }

    #[gpui::test]
    async fn the_chosen_editor_names_the_menu_items(cx: &mut TestAppContext) {
        let (shell, mut window) = super::super::tests::open(cx).await;
        shell.read_with(&window, |shell, _| {
            assert_eq!(shell.editor(), None);
            assert_eq!(shell.editor_label(), "Open in external editor");
        });
        shell.update_in(&mut window, |shell, window, cx| {
            shell.services.capabilities.external_tools = true;
            shell.services.tools = Some(std::sync::Arc::new(|| InstalledTools {
                editors: vec![tool("First"), tool("Second")],
                shells: vec![tool("Prompt")],
            }));
            shell.open(Overlay::Preferences, window, cx);
        });
        window.run_until_parked();
        let choose = |shell: &mut Shell, name: &str, window: &mut Window, cx: &mut Context<_>| {
            shell.set_preference(Key::Editor, Value::Text(name.into()), window, cx);
        };
        shell.update_in(&mut window, |shell, window, cx| {
            // Until one is chosen, it is the first, as in Desktop.
            assert_eq!(shell.editor_label(), "Open in First");
            assert_eq!(shell.terminal_label(), "Open in Prompt");
            choose(shell, "Second", window, cx);
            assert_eq!(shell.editor_label(), "Open in Second");
            // Cancel puts the first one back.
            shell.dismiss(window, cx);
            assert_eq!(shell.editor_label(), "Open in First");

            shell.open(Overlay::Preferences, window, cx);
            choose(shell, "", window, cx);
            assert_eq!(shell.editor_label(), "Open in external editor");
            assert_eq!(shell.editor(), None);
            let program = std::env::current_exe().unwrap();
            let fields = &shell.integrations.editor;
            let (path, arguments) = (fields.path.clone(), fields.arguments.clone());
            let text = program.to_string_lossy().into_owned();
            path.update(cx, |field, cx| field.set_value(text, window, cx));
            arguments.update(cx, |field, cx| field.set_value("--wait", window, cx));
            // Arguments that leave out the file are not taken over.
            assert!(shell.keep_integrations(cx));
            assert_eq!(shell.editor().unwrap().arguments, [TARGET_PATH]);
            arguments.update(cx, |field, cx| {
                field.set_value("--wait \"%TARGET_PATH%\"", window, cx)
            });
            assert!(shell.keep_integrations(cx));
            let editor = shell.editor().unwrap();
            assert_eq!(editor.program, program);
            assert_eq!(editor.arguments, ["--wait", TARGET_PATH]);
        });
    }
}
