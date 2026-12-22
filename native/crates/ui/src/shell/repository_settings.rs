//! Desktop's Repository settings dialog (`app/src/ui/repository-settings`): a vertical tab bar
//! with Remote, Ignored files and Git config.

use super::*;
use crate::controls::{Octicon, octicon};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    Remote,
    IgnoredFiles,
    GitConfig,
}

impl SettingsTab {
    const ALL: [Self; 3] = [Self::Remote, Self::IgnoredFiles, Self::GitConfig];

    fn label(self) -> &'static str {
        match self {
            Self::Remote => "Remote",
            Self::IgnoredFiles if cfg!(target_os = "macos") => "Ignored Files",
            Self::IgnoredFiles => "Ignored files",
            Self::GitConfig if cfg!(target_os = "macos") => "Git Config",
            Self::GitConfig => "Git config",
        }
    }

    fn icon(self) -> Octicon {
        match self {
            Self::Remote => Octicon::SERVER,
            Self::IgnoredFiles => Octicon::FILE,
            Self::GitConfig => Octicon::GIT_COMMIT,
        }
    }
}

/// The Ignored files tab: the editor, and the file as last read (`None` while reading).
pub(super) struct IgnoreEditor {
    pub editor: Entity<TextareaState>,
    pub original: Option<Result<Option<String>, String>>,
    pub task: Option<(Task<()>, CancelToken)>,
}

impl IgnoreEditor {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            editor: cx.new(|cx| TextareaState::new(window, cx).rows(12)),
            original: None,
            task: None,
        }
    }
}

impl Shell {
    fn select_settings_tab(
        &mut self,
        tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings_tab = tab;
        if tab == SettingsTab::IgnoredFiles && self.ignore.original.is_none() {
            self.read_ignore_file(window, cx);
        }
        cx.notify();
    }

    fn read_ignore_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = access.service.clone();
        if let Some((_, cancel)) = self.ignore.task.take() {
            cancel.cancel();
        }
        self.ignore.original = None;
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move { service.ignore_file(&registration, &worker_cancel) })
                .await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if let Ok(text) = &result {
                    let text = text.clone().unwrap_or_default();
                    shell
                        .ignore
                        .editor
                        .update(cx, |editor, cx| editor.set_value(text, window, cx));
                }
                shell.ignore.original = Some(result.map_err(String::from));
                shell.ignore.task.take();
                cx.notify();
            });
        });
        self.ignore.task = Some((task, cancel));
    }

    fn save_ignore_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Ok(original)) = self.ignore.original.clone() else {
            return;
        };
        if self.ignore.task.is_some() {
            return;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = access.service.clone();
        let text = self.ignore.editor.read(cx).value().to_string();
        let saved = text.clone();
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = cx
                .background_spawn(async move {
                    service.save_ignore_file(
                        &registration,
                        original.as_deref(),
                        &text,
                        &worker_cancel,
                    )
                })
                .await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.ignore.task.take();
                match result {
                    Ok(()) => {
                        // The saved text is the file now; later saves compare against it.
                        shell.notice = Some("Saved .gitignore.".into());
                        shell.ignore.original = Some(Ok(Some(saved)));
                        shell.refresh(window, cx);
                    }
                    Err(message) => shell.notify_error(message),
                }
                cx.notify();
            });
        });
        self.ignore.task = Some((task, cancel));
        cx.notify();
    }

    pub(super) fn repository_settings_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let tabs = SettingsTab::ALL
            .into_iter()
            .enumerate()
            .map(|(index, tab)| {
                let selected = self.settings_tab == tab;
                crate::controls::plain_button_frame(
                    ("settings-tab", index),
                    tab.label(),
                    true,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.select_settings_tab(tab, window, cx)
                    }),
                )
                .role(Role::Tab)
                .aria_selected(selected)
                .w_full()
                .min_h(px(32.))
                .gap_2()
                .border_0()
                .bg(if selected {
                    colors.selected
                } else {
                    gpui::transparent_black()
                })
                .when(selected, |tab| tab.font_weight(gpui::FontWeight::SEMIBOLD))
                .when(!selected, |tab| tab.hover(|s| s.bg(colors.hover)))
                .child(octicon(
                    tab.icon(),
                    if selected { colors.text } else { colors.muted },
                ))
                .child(gpui::Text::new_inaccessible(tab.label().into()))
            });
        let content = match self.settings_tab {
            SettingsTab::Remote => self.remotes_view(colors, cx),
            SettingsTab::IgnoredFiles => self.ignored_files_view(colors, cx),
            SettingsTab::GitConfig => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text!(
                    "Commits in this repository use the identity chosen for it: your global Git config, a local Git config, or a GitHub account."
                ))
                .child(div().flex().child(button(
                    "settings-commit-identity",
                    "Edit commit identity…",
                    true,
                    colors,
                    cx.listener(|this, _, window, cx| this.open_commit_identity(window, cx)),
                )))
                .into_any_element(),
        };
        div()
            .flex()
            .gap_4()
            .min_h(px(360.))
            .child(
                div()
                    .id("repository-settings-tabs")
                    .role(Role::TabList)
                    .aria_label("Repository settings")
                    .aria_orientation(gpui::Orientation::Vertical)
                    .flex_none()
                    .w(px(150.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(tabs),
            )
            .child(div().flex_1().min_w_0().child(content))
            .into_any_element()
    }

    fn ignored_files_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        let panel = match &self.ignore.original {
            None => panel.child(status(
                "ignore-loading",
                "Reading .gitignore…",
                false,
                colors,
            )),
            Some(Err(message)) => panel.child(status("ignore-error", message.clone(), true, colors)),
            Some(Ok(_)) => panel
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(text!("Editing"))
                        .child(crate::controls::ref_chip("ignore-file-name", ".gitignore", colors)),
                )
                .child(div().w_full().child(gpui::Text::new(
                            ElementId::from("ignore-description"),
                            SharedString::from("This file specifies intentionally untracked files that Git should ignore. Files already tracked by Git are not affected."),
                )))
                .child(crate::controls::link_button(
                    "ignore-learn-more",
                    "Learn more about gitignore files",
                    true,
                    colors,
                    |_, _, cx| cx.open_url("https://git-scm.com/docs/gitignore"),
                ))
                .child(Textarea::new(&self.ignore.editor).aria_label(".gitignore rules"))
                .child(
                    div().flex().justify_end().child(crate::controls::primary_button(
                        "save-ignore-file",
                        "Save",
                        self.ignore.task.is_none(),
                        colors,
                        cx.listener(|this, _, window, cx| this.save_ignore_file(window, cx)),
                    )),
                ),
        };
        panel.into_any_element()
    }
}
