//! Repository commands reachable from Desktop's keyboard shortcuts, and the "No local changes"
//! view that suggests them.

use super::*;
use crate::controls::{Octicon, octicon};
use desktop_core::{GitHubPage, Inspection, SyncKind, ToolLaunch};
use gpui::Div;

/// A shortcut as Desktop's menus show it on this platform.
pub(super) const fn shortcut(windows: &'static str, macos: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else {
        windows
    }
}

impl Shell {
    fn repository_command_ready(&self) -> bool {
        self.overlay.is_none()
            && self.folder_prompt.is_none()
            && !self.quitting
            && !self.registration_edit
            && self.local_task.is_none()
            && self.inspection().is_some()
    }

    pub(super) fn shortcut_sync(
        &mut self,
        kind: SyncKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.repository_command_ready() {
            self.preview_sync(kind, None, window, cx);
        }
    }

    pub(super) fn show_in_file_manager(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repository_command_ready() {
            self.launch_local_path(None, false, window, cx);
        }
    }

    pub(super) fn open_in_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.repository_command_ready() {
            return;
        }
        match self.configured_tool(Key::UseCustomEditor, Key::CustomEditor) {
            Some(executable) => self.launch_external_tool(
                ToolLaunch::Editor {
                    executable,
                    file: None,
                },
                window,
                cx,
            ),
            None => {
                self.notice =
                    Some("Choose an external editor in Preferences, under Integrations.".into());
                cx.notify();
            }
        }
    }

    pub(super) fn terminal_available(&self) -> bool {
        cfg!(windows)
            || self
                .configured_tool(Key::UseCustomShell, Key::CustomShell)
                .is_some()
    }

    pub(super) fn open_in_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repository_command_ready() && self.terminal_available() {
            let shell = self.configured_tool(Key::UseCustomShell, Key::CustomShell);
            self.launch_external_tool(ToolLaunch::Terminal(shell), window, cx);
        }
    }

    pub(super) fn github_page_available(&self) -> bool {
        self.services.github.is_some()
            && self
                .github
                .as_ref()
                .is_some_and(|state| state.has_selected_remote())
    }

    pub(super) fn view_on_github(&mut self, cx: &mut Context<Self>) {
        if self.repository_command_ready() {
            self.open_github_page(GitHubPage::Repository, cx);
        }
    }

    pub(super) fn shortcut_new_repository(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.repositories.is_some()
            && self.overlay.is_none()
            && self.local_task.is_none()
        {
            self.open_create_local(window, cx);
        }
    }

    pub(super) fn shortcut_clone_repository(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if cfg!(windows)
            && self.services.repositories.is_some()
            && self.overlay.is_none()
            && self.local_task.is_none()
        {
            self.open_clone_local(window, cx);
        }
    }

    /// Desktop's `NoChanges` interstitial: a header with the paper-stack illustration, the
    /// branch's next step, and the repository's open actions.
    pub(super) fn no_changes_view(
        &self,
        inspection: &Inspection,
        active: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let status = &inspection.status;
        let remote = status
            .upstream
            .as_deref()
            .and_then(|upstream| upstream.split_once('/'))
            .map_or("origin", |(remote, _)| remote)
            .to_owned();
        let on_github = self.github_page_available();
        let where_remote = if on_github { "GitHub" } else { "the remote" };
        let stash = status.branch.as_deref().filter(|branch| {
            inspection
                .stashes
                .iter()
                .any(|stash| stash.desktop_marker.as_deref() == Some(*branch))
        });
        let primary: Option<gpui::AnyElement> = match (&status.branch, status.divergence) {
            (Some(_), _) if stash.is_some() => Some(
                suggested_action(
                    "suggested-view-stash",
                    "View your stashed changes".into(),
                    Some("You have changes in progress that you have not yet committed.".into()),
                    "Stashed changes are listed in the Repository menu".into(),
                    "View stash",
                    true,
                    active,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open(Overlay::Stashes, window, cx)),
                )
                .into_any_element(),
            ),
            // Desktop offers to publish the whole repository while it has no remote.
            (Some(_), _)
                if status.head.is_some()
                    && self.services.github.is_some()
                    && self.active_remote_facts().is_some_and(|facts| !facts.any) =>
            {
                Some(
                    suggested_action(
                        "suggested-publish-repository",
                        "Publish your repository to GitHub".into(),
                        Some("This repository is currently only available on your local machine. By publishing it on GitHub you can share it, and collaborate with others.".into()),
                        format!(
                            "Always available in the toolbar for local repositories or {}",
                            shortcut("Ctrl+P", "⌘P")
                        ),
                        "Publish repository",
                        true,
                        active,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.open_github_publication(window, cx)),
                    )
                    .into_any_element(),
                )
            }
            (Some(branch), _) if status.upstream.is_none() && status.head.is_some() => Some(
                suggested_action(
                    "suggested-publish-branch",
                    "Publish your branch".into(),
                    Some(format!(
                        "The current branch ({branch}) hasn't been published to the remote yet. By publishing it {}you can share it, {}and collaborate with others.",
                        if on_github { "to GitHub " } else { "" },
                        if on_github { "open a pull request, " } else { "" },
                    )),
                    format!("Always available in the toolbar or {}", shortcut("Ctrl+P", "⌘P")),
                    "Publish branch",
                    true,
                    active,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.shortcut_sync(SyncKind::Push, window, cx)),
                )
                .into_any_element(),
            ),
            (Some(branch), Some((_, behind))) if behind > 0 => Some(
                suggested_action(
                    "suggested-pull",
                    format!(
                        "Pull {behind} {} from the {remote} remote",
                        if behind == 1 { "commit" } else { "commits" }
                    ),
                    Some(format!(
                        "The current branch ({branch}) has {} on {where_remote} that {} exist on your machine.",
                        if behind == 1 { "a commit" } else { "commits" },
                        if behind == 1 { "does not" } else { "do not" },
                    )),
                    format!(
                        "Always available in the toolbar when there are remote changes or {}",
                        shortcut("Ctrl+Shift+P", "⇧⌘P")
                    ),
                    &format!("Pull {remote}"),
                    true,
                    active,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.shortcut_sync(SyncKind::Pull, window, cx)),
                )
                .into_any_element(),
            ),
            (Some(_), Some((ahead, 0))) if ahead > 0 => Some(
                suggested_action(
                    "suggested-push",
                    format!("Push commits to the {remote} remote"),
                    Some(format!(
                        "You have {} waiting to be pushed to {where_remote}.",
                        if ahead == 1 {
                            "1 local commit".to_owned()
                        } else {
                            format!("{ahead} local commits")
                        }
                    )),
                    format!(
                        "Always available in the toolbar when there are local commits waiting to be pushed or {}",
                        shortcut("Ctrl+P", "⌘P")
                    ),
                    &format!("Push {remote}"),
                    true,
                    active,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.shortcut_sync(SyncKind::Push, window, cx)),
                )
                .into_any_element(),
            ),
            _ => None,
        };
        let file_manager = if cfg!(target_os = "macos") {
            "Finder"
        } else if cfg!(windows) {
            "Explorer"
        } else {
            "your File Manager"
        };
        let mut secondary: Vec<gpui::AnyElement> = Vec::new();
        if self
            .configured_tool(Key::UseCustomEditor, Key::CustomEditor)
            .is_some()
        {
            secondary.push(
                suggested_action(
                    "suggested-open-editor",
                    "Open the repository in your external editor".into(),
                    None,
                    format!("Repository menu or {}", shortcut("Ctrl+Shift+A", "⇧⌘A")),
                    "Open in editor",
                    false,
                    active,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_in_editor(window, cx)),
                )
                .into_any_element(),
            );
        }
        secondary.push(
            suggested_action(
                "suggested-show-files",
                format!("View the files of your repository in {file_manager}"),
                None,
                format!("Repository menu or {}", shortcut("Ctrl+Shift+F", "⇧⌘F")),
                if cfg!(target_os = "macos") {
                    "Show in Finder"
                } else {
                    "Show in Explorer"
                },
                false,
                active,
                colors,
                cx.listener(|shell, _, window, cx| shell.show_in_file_manager(window, cx)),
            )
            .into_any_element(),
        );
        if on_github {
            secondary.push(
                suggested_action(
                    "suggested-view-on-github",
                    "Open the repository page on GitHub in your browser".into(),
                    None,
                    format!("Repository menu or {}", shortcut("Ctrl+Shift+G", "⇧⌘G")),
                    "View on GitHub",
                    false,
                    active,
                    colors,
                    cx.listener(|shell, _, _, cx| shell.view_on_github(cx)),
                )
                .into_any_element(),
            );
        }
        let group = |id: &'static str, children: Vec<gpui::AnyElement>| {
            div()
                .id(id)
                .role(Role::Group)
                .flex()
                .flex_col()
                .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                .border_1()
                .border_color(colors.border)
                .bg(colors.background)
                .children(children.into_iter().enumerate().map(|(index, child)| {
                    div()
                        .when(index > 0, |row| {
                            row.border_t_1().border_color(colors.border)
                        })
                        .child(child)
                }))
        };
        div()
            .id("no-changes")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(640.))
                    .px(px(20.))
                    .py(px(40.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(20.))
                            .pb(px(10.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .id("no-changes-heading")
                                            .role(Role::Heading)
                                            .text_size(px(20.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .child(text!("No local changes")),
                                    )
                                    .child(div().text_color(colors.muted).child(text!(
                                        "There are no uncommitted changes in this repository. Here are some friendly suggestions for what to do next."
                                    ))),
                            )
                            .child(
                                gpui::img(crate::illustrations::paper_stack())
                                    .flex_none()
                                    .w(px(70.))
                                    .h(px(73.)),
                            ),
                    )
                    .when_some(primary, |content, action| {
                        content.child(group("suggested-primary", vec![action]))
                    })
                    .child(group("suggested-secondary", secondary)),
            )
            .into_any_element()
    }
}

impl Shell {
    /// Desktop's `NoRepositoriesView`: "Let's get started!" with large actions, the drag and
    /// drop tip, and the welcome illustrations.
    pub(super) fn no_repositories_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let idle = self.overlay.is_none() && self.local_task.is_none() && !self.quitting;
        let real = self.services.repositories.is_some();
        let mut actions: Vec<gpui::AnyElement> = Vec::new();
        if self.services.github.is_some() {
            actions.push(
                large_action(
                    "github-tutorial-empty",
                    Octicon::MORTAR_BOARD,
                    "Create a tutorial repository…",
                    true,
                    idle,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_tutorial(window, cx)),
                )
                .into_any_element(),
            );
        }
        if cfg!(windows) && real {
            actions.push(
                large_action(
                    "clone-empty",
                    Octicon::REPO_CLONE,
                    "Clone a repository from the Internet…",
                    false,
                    idle,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_clone_local(window, cx)),
                )
                .into_any_element(),
            );
        }
        if real {
            actions.push(
                large_action(
                    "create-local-empty",
                    Octicon::PLUS,
                    "Create a New Repository on your local drive…",
                    false,
                    idle,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_create_local(window, cx)),
                )
                .into_any_element(),
            );
        }
        actions.push(
            large_action(
                "choose-folder",
                Octicon::FILE_DIRECTORY,
                "Add an Existing Repository from your local drive…",
                false,
                self.command_enabled(Command::Browse),
                colors,
                cx.listener(|shell, _, window, cx| shell.run(Command::Browse, window, cx)),
            )
            .into_any_element(),
        );
        actions.push(
            large_action(
                "choose-demo",
                Octicon::REPO,
                if real {
                    "Choose a recent repository…"
                } else {
                    "Choose a simulated repository"
                },
                false,
                self.command_enabled(Command::Repositories),
                colors,
                cx.listener(|shell, _, window, cx| shell.run(Command::Repositories, window, cx)),
            )
            .into_any_element(),
        );
        if !real {
            actions.push(
                large_action(
                    "tutorial",
                    Octicon::MORTAR_BOARD,
                    "Resume local tutorial",
                    false,
                    idle,
                    colors,
                    cx.listener(|this, _, window, cx| {
                        this.settings.tutorial_step =
                            this.settings.tutorial_step.saturating_add(1).min(2);
                        this.notice = Some(
                            match this.settings.tutorial_step {
                                1 => "Choose a simulated repository to see Changes and History.",
                                _ => "Open Changes and try a simulated submission.",
                            }
                            .into(),
                        );
                        this.queue_save(window, cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }
        div()
            .id("no-repositories")
            .relative()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .p(px(60.))
            .child(
                gpui::img(crate::illustrations::welcome_left_top())
                    .absolute()
                    .right(px(80.))
                    .top(px(40.))
                    .w(gpui::relative(0.2))
                    .h(gpui::relative(0.2))
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .child(
                gpui::img(crate::illustrations::welcome_left_bottom())
                    .absolute()
                    .right(px(10.))
                    .bottom(px(10.))
                    .w(gpui::relative(0.4))
                    .h(gpui::relative(0.4))
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .child(
                div()
                    .id("lets-get-started")
                    .role(Role::Group)
                    .aria_label("Let's get started!")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .mb(px(40.))
                            .child(
                                div()
                                    .id("lets-get-started-heading")
                                    .role(Role::Heading)
                                    .text_size(px(28.))
                                    .font_weight(gpui::FontWeight::LIGHT)
                                    .child(text!("Let's get started!")),
                            )
                            .child(text!(if real {
                                "Add a repository to start collaborating"
                            } else {
                                "Choose a simulated repository to try the app"
                            }))
                            .when_some(self.services.repositories.as_ref(), |header, access| {
                                header.child(
                                    div()
                                        .pt_1()
                                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                        .text_color(colors.muted)
                                        .child(text!(access.tool_label.clone())),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(gpui::relative(0.5))
                            .min_w(px(320.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .children(actions)
                            .when(real, |pane| {
                                pane.child(
                                    div()
                                        .id("drag-drop-info")
                                        .flex()
                                        .items_start()
                                        .gap(px(10.))
                                        .mt(px(10.))
                                        .p(px(20.))
                                        .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                                        .border_2()
                                        .border_dashed()
                                        .border_color(colors.border_strong)
                                        .bg(colors.surface_alt)
                                        .child(octicon(Octicon::LIGHT_BULB, colors.text))
                                        .child(text!(
                                            "ProTip! You can drag & drop an existing repository folder here to add it to Desktop"
                                        )),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}

/// A button from Desktop's get-started button group: a 24px icon and left-aligned text.
fn large_action(
    id: &'static str,
    symbol: Octicon,
    label: &'static str,
    primary: bool,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let frame = crate::controls::plain_button_frame(id, label, enabled, colors, click)
        .w_full()
        .h_auto()
        .min_h(px(50.))
        .p(px(10.))
        .justify_start()
        .gap(px(10.))
        .child(
            octicon(
                symbol,
                if primary {
                    colors.button_text
                } else {
                    colors.text
                },
            )
            .size(px(24.)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(gpui::Text::new_inaccessible(label.into())),
        );
    if primary {
        frame
            .bg(if enabled {
                colors.button
            } else {
                colors.button.opacity(0.6)
            })
            .border_color(colors.button)
            .text_color(colors.button_text)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .when(enabled, |el| el.hover(|s| s.bg(colors.button_hover)))
    } else {
        frame.when(enabled, |el| el.hover(|s| s.bg(colors.secondary_hover)))
    }
}

/// One of Desktop's suggested actions: a title, an optional description, where else to find
/// the command, and its button.
#[allow(clippy::too_many_arguments)]
fn suggested_action(
    id: &'static str,
    title: String,
    description: Option<String>,
    discoverability: String,
    button: &str,
    primary: bool,
    enabled: bool,
    colors: Palette,
    click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let button = if primary {
        crate::controls::primary_button(
            SharedString::from(format!("{id}-button")),
            button.to_owned(),
            enabled,
            colors,
            click,
        )
    } else {
        crate::controls::button(
            SharedString::from(format!("{id}-button")),
            button.to_owned(),
            enabled,
            colors,
            click,
        )
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(16.))
        .p(px(16.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .child(text!(title)),
                )
                .when_some(description, |column, description| {
                    column.child(text!(description))
                })
                .child(
                    div()
                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                        .text_color(colors.muted)
                        .child(text!(discoverability)),
                ),
        )
        .child(button.flex_none().min_w(px(120.)).justify_center())
}
