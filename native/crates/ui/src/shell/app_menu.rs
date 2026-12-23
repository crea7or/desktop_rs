//! The application menu: Desktop's menu bar (File, Repository, Branch, Help) collapsed into
//! one dropdown under the toolbar's menu button, with the same grouping and accelerators.

use super::*;
use crate::controls::{Octicon, accelerator, menu_item, menu_separator, octicon};

const fn keys(windows: &'static str, macos: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        macos
    } else {
        windows
    }
}

/// Desktop's Edit menu roles, sent to the focused text field.
#[derive(Clone, Copy)]
enum EditRole {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditRole {
    fn action(self) -> Box<dyn gpui::Action> {
        use gpui_component::input;
        match self {
            Self::Undo => Box::new(input::Undo),
            Self::Redo => Box::new(input::Redo),
            Self::Cut => Box::new(input::Cut),
            Self::Copy => Box::new(input::Copy),
            Self::Paste => Box::new(input::Paste),
            Self::SelectAll => Box::new(input::SelectAll),
        }
    }
}

/// A Windows accelerator in macOS notation on macOS (Ctrl+Z becomes ⌘Z, Ctrl+Y becomes ⇧⌘Z).
fn macos_keys(windows: &'static str) -> &'static str {
    if !cfg!(target_os = "macos") {
        return windows;
    }
    match windows {
        "Ctrl+Z" => "⌘Z",
        "Ctrl+Y" => "⇧⌘Z",
        "Ctrl+X" => "⌘X",
        "Ctrl+C" => "⌘C",
        "Ctrl+V" => "⌘V",
        "Ctrl+A" => "⌘A",
        other => other,
    }
}

impl Shell {
    fn command_item(
        &self,
        id: &'static str,
        label: &'static str,
        command: Command,
        shortcut: Option<&'static str>,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let enabled = self.command_enabled(command)
            && (self.overlay.is_none() || self.overlay == Some(Overlay::Menu));
        menu_item(
            id,
            label,
            enabled,
            colors,
            cx.listener(move |this, _, window, cx| this.run(command, window, cx)),
        )
        .track_focus(&self.next_menu_focus())
        .when_some(shortcut, |item, keys| item.child(accelerator(keys)))
    }

    fn action_item(
        &self,
        id: &'static str,
        label: &'static str,
        enabled: bool,
        colors: Palette,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        menu_item(
            id,
            label,
            enabled,
            colors,
            cx.listener(move |this, _, window, cx| action(this, window, cx)),
        )
        .track_focus(&self.next_menu_focus())
    }

    /// The focus handle for the next item of the open menu pane, in render order.
    fn next_menu_focus(&self) -> FocusHandle {
        let index = self.menu_focus.rendered.get();
        self.menu_focus.rendered.set(index + 1);
        self.menu_focus.items[index.min(self.menu_focus.items.len() - 1)].clone()
    }

    /// Desktop's menu keys: Up and Down move within a pane, Right enters the open section's
    /// items, Left returns to its section. Returns whether the key was handled.
    pub(super) fn menu_key(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let sections = self.menu_focus.visible_sections.borrow().clone();
        let items = &self.menu_focus.items[..self
            .menu_focus
            .rendered
            .get()
            .min(self.menu_focus.items.len())];
        let in_section = sections
            .iter()
            .position(|section| self.menu_focus.sections[*section as usize].is_focused(window));
        let in_items = items.iter().position(|item| item.is_focused(window));
        let step = |index: Option<usize>, len: usize, forward: bool| match index {
            _ if len == 0 => None,
            None => Some(if forward { 0 } else { len - 1 }),
            Some(index) if forward => Some((index + 1) % len),
            Some(index) => Some((index + len - 1) % len),
        };
        if super::title_bar::TITLE_BAR {
            // Desktop's menu bar: Left and Right open the neighbouring menu, Up and Down move
            // through the open one.
            match key {
                "left" | "right" => {
                    let index = sections
                        .iter()
                        .position(|section| *section == self.menu_section);
                    let Some(next) = step(index, sections.len(), key == "right") else {
                        return false;
                    };
                    self.menu_section = sections[next];
                    // Item handles are reused in render order, so the first one will be the
                    // new menu's first item.
                    window.focus(&self.menu_focus.items[0].clone(), cx);
                }
                "up" | "down" => {
                    let Some(next) = step(in_items, items.len(), key == "down") else {
                        return false;
                    };
                    window.focus(&items[next].clone(), cx);
                }
                _ => return false,
            }
            cx.notify();
            return true;
        }
        match (key, in_section, in_items) {
            ("up" | "down", Some(_), _) => {
                let Some(next) = step(in_section, sections.len(), key == "down") else {
                    return false;
                };
                self.menu_section = sections[next];
                window.focus(&self.menu_focus.sections[sections[next] as usize], cx);
            }
            ("up" | "down", None, _) => {
                let Some(next) = step(in_items, items.len(), key == "down") else {
                    return false;
                };
                window.focus(&items[next].clone(), cx);
            }
            ("right", Some(_), _) => {
                let Some(first) = items.first().cloned() else {
                    return false;
                };
                window.focus(&first, cx);
            }
            ("left", None, Some(_)) => {
                window.focus(
                    &self.menu_focus.sections[self.menu_section as usize].clone(),
                    cx,
                );
            }
            _ => return false,
        }
        cx.notify();
        true
    }

    /// The menus that have items now, in Desktop's order.
    pub(super) fn menu_sections(&self) -> Vec<MenuSection> {
        let inspection = self.inspection();
        let mut sections = vec![MenuSection::File, MenuSection::Edit, MenuSection::View];
        if inspection.is_some() || self.command_enabled(Command::RenameRepository) {
            sections.push(MenuSection::Repository);
        }
        if inspection.is_some() {
            sections.push(MenuSection::Branch);
        }
        if self.services.github.is_some() {
            sections.push(MenuSection::Help);
        }
        sections
    }

    pub(super) fn app_menu(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        self.menu_focus.rendered.set(0);
        let idle = self.activity().idle();
        let inspection = self.inspection();
        let on_branch = inspection.is_some_and(|inspection| {
            inspection.operation.is_none()
                && inspection.status.branch.is_some()
                && inspection.status.head.is_some()
        });
        let sections = self.menu_sections();
        let open = if sections.contains(&self.menu_section) {
            self.menu_section
        } else {
            MenuSection::File
        };
        self.menu_focus.visible_sections.replace(sections.clone());
        let mut items: Vec<gpui::AnyElement> = Vec::new();
        match open {
            MenuSection::File => {
                {
                    items.push(
                        self.action_item(
                            "create-local-menu",
                            "New repository…",
                            true,
                            colors,
                            |this, window, cx| this.open_create_local(window, cx),
                            cx,
                        )
                        .child(accelerator(keys("Ctrl+N", "⌘N")))
                        .into_any_element(),
                    );
                }
                items.push(
                    self.command_item(
                        "menu-open-folder",
                        "Add local repository…",
                        Command::Browse,
                        Some(keys("Ctrl+O", "⌘O")),
                        colors,
                        cx,
                    )
                    .into_any_element(),
                );
                if cfg!(windows) {
                    items.push(
                        self.action_item(
                            "clone-local-menu",
                            "Clone repository…",
                            idle,
                            colors,
                            |this, window, cx| this.open_clone_local(window, cx),
                            cx,
                        )
                        .child(accelerator(keys("Ctrl+Shift+O", "⇧⌘O")))
                        .into_any_element(),
                    );
                }
                items.push(menu_separator(colors).into_any_element());
                items.push(
                    self.command_item(
                        "menu-prefs",
                        if cfg!(target_os = "macos") {
                            "Settings…"
                        } else {
                            "Options…"
                        },
                        Command::Preferences,
                        Some(keys("Ctrl+,", "⌘,")),
                        colors,
                        cx,
                    )
                    .into_any_element(),
                );
                items.push(menu_separator(colors).into_any_element());
                items.push(
                    self.command_item(
                        "menu-quit",
                        if cfg!(target_os = "macos") {
                            "Quit"
                        } else {
                            "Exit"
                        },
                        Command::Quit,
                        Some(keys("Ctrl+Q", "⌘Q")),
                        colors,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            MenuSection::Edit => {
                // Desktop's role items: they act on the text field that had focus before the
                // menu opened.
                let groups: [&[(&'static str, &'static str, &'static str, EditRole)]; 2] = [
                    &[
                        ("menu-undo", "Undo", "Ctrl+Z", EditRole::Undo),
                        ("menu-redo", "Redo", "Ctrl+Y", EditRole::Redo),
                    ],
                    &[
                        ("menu-cut", "Cut", "Ctrl+X", EditRole::Cut),
                        ("menu-copy", "Copy", "Ctrl+C", EditRole::Copy),
                        ("menu-paste", "Paste", "Ctrl+V", EditRole::Paste),
                        (
                            "menu-select-all",
                            "Select all",
                            "Ctrl+A",
                            EditRole::SelectAll,
                        ),
                    ],
                ];
                for (index, group) in groups.into_iter().enumerate() {
                    if index > 0 {
                        items.push(menu_separator(colors).into_any_element());
                    }
                    for &(id, label, shortcut, role) in group {
                        items.push(
                            self.action_item(
                                id,
                                label,
                                true,
                                colors,
                                move |this, window, cx| {
                                    let target = this.edit_focus.clone();
                                    this.dismiss(window, cx);
                                    if let Some(target) = target {
                                        window.focus(&target, cx);
                                    }
                                    // After the field has focus again.
                                    window.defer(cx, move |window, cx| {
                                        window.dispatch_action(role.action(), cx);
                                    });
                                },
                                cx,
                            )
                            .child(accelerator(macos_keys(shortcut)))
                            .into_any_element(),
                        );
                    }
                }
            }
            MenuSection::View => {
                for (id, label, command, shortcut) in [
                    (
                        "menu-show-changes",
                        "Changes",
                        Command::Changes,
                        Some(keys("Ctrl+1", "⌘1")),
                    ),
                    (
                        "menu-show-history",
                        "History",
                        Command::History,
                        Some(keys("Ctrl+2", "⌘2")),
                    ),
                    (
                        "menu-show-graph",
                        "Graph",
                        Command::Graph,
                        Some(keys("Ctrl+3", "⌘3")),
                    ),
                    (
                        "menu-repos",
                        "Repository list",
                        Command::Repositories,
                        Some(keys("Ctrl+T", "⌘T")),
                    ),
                    (
                        "menu-branches",
                        "Branches list",
                        Command::Branches,
                        Some(keys("Ctrl+B", "⌘B")),
                    ),
                ] {
                    items.push(
                        self.command_item(id, label, command, shortcut, colors, cx)
                            .into_any_element(),
                    );
                }
                items.push(menu_separator(colors).into_any_element());
                items.push(
                    self.command_item(
                        "menu-refresh",
                        "Refresh",
                        Command::Refresh,
                        Some("F5"),
                        colors,
                        cx,
                    )
                    .into_any_element(),
                );
            }
            MenuSection::Repository => {
                if inspection.is_some() {
                    items.push(
                        self.action_item(
                            "open-worktree",
                            if cfg!(target_os = "macos") {
                                "Show in Finder"
                            } else {
                                "Show in Explorer"
                            },
                            true,
                            colors,
                            |this, window, cx| {
                                this.dismiss(window, cx);
                                this.launch_local_path(None, false, window, cx);
                            },
                            cx,
                        )
                        .child(accelerator(keys("Ctrl+Shift+F", "⇧⌘F")))
                        .into_any_element(),
                    );
                    if cfg!(windows)
                        || self
                            .configured_tool(Key::UseCustomShell, Key::CustomShell)
                            .is_some()
                    {
                        items.push(
                            self.action_item(
                                "open-terminal",
                                "Open in terminal",
                                true,
                                colors,
                                |this, window, cx| {
                                    this.launch_external_tool(
                                        desktop_core::ToolLaunch::Terminal(this.configured_tool(
                                            Key::UseCustomShell,
                                            Key::CustomShell,
                                        )),
                                        window,
                                        cx,
                                    )
                                },
                                cx,
                            )
                            .child(accelerator(keys("Ctrl+`", "⌃`")))
                            .into_any_element(),
                        );
                    }
                    if let Some(executable) =
                        self.configured_tool(Key::UseCustomEditor, Key::CustomEditor)
                    {
                        items.push(
                            self.action_item(
                                "open-configured-editor",
                                "Open in editor",
                                true,
                                colors,
                                move |this, window, cx| {
                                    this.launch_external_tool(
                                        desktop_core::ToolLaunch::Editor {
                                            executable: executable.clone(),
                                            file: None,
                                        },
                                        window,
                                        cx,
                                    )
                                },
                                cx,
                            )
                            .child(accelerator(keys("Ctrl+Shift+A", "⇧⌘A")))
                            .into_any_element(),
                        );
                    }
                    items.push(menu_separator(colors).into_any_element());
                    items.push(
                        self.action_item(
                            "repository-remotes",
                            "Repository settings…",
                            idle,
                            colors,
                            |this, window, cx| this.open_remotes(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "menu-worktrees",
                            "Worktrees…",
                            idle,
                            colors,
                            |this, window, cx| this.open_worktrees(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "stashes-menu",
                            "Stashes…",
                            true,
                            colors,
                            |this, window, cx| this.open(Overlay::Stashes, window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "commit-identity-menu",
                            "Commit identity…",
                            true,
                            colors,
                            |this, window, cx| this.open_commit_identity(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "local-tools",
                            "Local repository actions…",
                            true,
                            colors,
                            |this, window, cx| this.open_local_tools(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(menu_separator(colors).into_any_element());
                }
                if self.command_enabled(Command::RenameRepository) {
                    items.push(
                        self.command_item(
                            "rename-repository",
                            "Edit repository alias…",
                            Command::RenameRepository,
                            None,
                            colors,
                            cx,
                        )
                        .into_any_element(),
                    );
                }
                if inspection.is_some() {
                    items.push(
                        self.action_item(
                            "forget-local-menu",
                            "Remove repository…",
                            true,
                            colors,
                            |this, window, cx| this.open(Overlay::ForgetLocal, window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                }
            }
            MenuSection::Branch => {
                if let Some(inspection) = inspection {
                    // Desktop's Compare to branch: History with its branch picker open.
                    items.push(
                        self.action_item(
                            "menu-compare-branch",
                            "Compare to branch",
                            inspection.status.head.is_some(),
                            colors,
                            |this, window, cx| {
                                if this.command_enabled(Command::History) {
                                    this.run(Command::History, window, cx);
                                    this.open(Overlay::CompareBranches, window, cx);
                                }
                            },
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "menu-merge-branch",
                            "Merge into current branch…",
                            on_branch,
                            colors,
                            |this, window, cx| this.open_merge_picker(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "menu-squash-branch",
                            "Squash and merge into current branch…",
                            on_branch,
                            colors,
                            |this, window, cx| this.open_squash_picker(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    items.push(
                        self.action_item(
                            "menu-rebase-branch",
                            "Rebase current branch…",
                            on_branch && inspection.status.upstream.is_none(),
                            colors,
                            |this, window, cx| this.open_rebase_picker(window, cx),
                            cx,
                        )
                        .into_any_element(),
                    );
                    if inspection.operation.is_none() && inspection.status.head.is_some() {
                        items.push(menu_separator(colors).into_any_element());
                        items.push(
                            self.action_item(
                                "undo-latest-menu",
                                "Undo latest local commit…",
                                true,
                                colors,
                                |this, window, cx| this.preview_undo_commit(window, cx),
                                cx,
                            )
                            .into_any_element(),
                        );
                    }
                }
            }
            MenuSection::Help => {
                items.push(
                    self.action_item(
                        "github-tutorial-menu",
                        "GitHub tutorial…",
                        idle,
                        colors,
                        |this, window, cx| this.open_tutorial(window, cx),
                        cx,
                    )
                    .into_any_element(),
                );
                // Desktop's Help menu: user guides, keyboard shortcuts, then About.
                items.push(
                    self.action_item(
                        "menu-user-guides",
                        "Show User Guides",
                        true,
                        colors,
                        |this, window, cx| {
                            this.dismiss(window, cx);
                            cx.open_url("https://docs.github.com/en/desktop");
                        },
                        cx,
                    )
                    .into_any_element(),
                );
                items.push(
                    self.action_item(
                        "menu-keyboard-shortcuts",
                        "Show keyboard shortcuts",
                        true,
                        colors,
                        |this, window, cx| {
                            this.dismiss(window, cx);
                            cx.open_url(
                                "https://docs.github.com/en/desktop/overview/keyboard-shortcuts",
                            );
                        },
                        cx,
                    )
                    .into_any_element(),
                );
                items.push(menu_separator(colors).into_any_element());
                items.push(
                    self.action_item(
                        "menu-about",
                        "About Desktop Native",
                        true,
                        colors,
                        |this, window, cx| this.open(Overlay::About, window, cx),
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        let pane = div()
            .id("application-menu-items")
            .role(Role::Group)
            .aria_label(open.label())
            .flex_1()
            .min_w_0()
            .py_1()
            .flex()
            .flex_col()
            .scroll_y()
            .children(items);
        if super::title_bar::TITLE_BAR {
            // The menu bar in the title bar holds the sections; the pane holds one menu.
            return pane.into_any_element();
        }
        div()
            .flex()
            .min_h_0()
            .child(
                div()
                    .id("application-menu-sections")
                    .flex_none()
                    .w(px(150.))
                    .py_1()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(colors.border)
                    .children(sections.into_iter().map(|section| {
                        let selected = section == open;
                        menu_item(
                            section.id(),
                            section.label(),
                            true,
                            colors,
                            cx.listener(move |this, _, _, cx| {
                                this.menu_section = section;
                                cx.notify();
                            }),
                        )
                        .track_focus(&self.menu_focus.sections[section as usize])
                        .aria_expanded(selected)
                        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                            if *hovered && this.menu_section != section {
                                this.menu_section = section;
                                cx.notify();
                            }
                        }))
                        .when(selected, |item| item.bg(colors.selected))
                        .child(octicon(Octicon::CHEVRON_RIGHT, colors.muted).size(px(12.)))
                    })),
            )
            .child(pane)
            .into_any_element()
    }
}

/// Focus handles for the application menu's two panes, reused across renders.
pub(super) struct MenuFocus {
    sections: [FocusHandle; 6],
    items: Vec<FocusHandle>,
    /// How many item handles the last render used, in order.
    rendered: std::cell::Cell<usize>,
    visible_sections: std::cell::RefCell<Vec<MenuSection>>,
}

impl MenuFocus {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            sections: std::array::from_fn(|_| cx.focus_handle()),
            items: (0..24).map(|_| cx.focus_handle()).collect(),
            rendered: std::cell::Cell::new(0),
            visible_sections: std::cell::RefCell::new(Vec::new()),
        }
    }
}

/// The top-level entries of Desktop's menu bar; each opens its items beside it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MenuSection {
    #[default]
    File,
    Edit,
    View,
    Repository,
    Branch,
    Help,
}

impl MenuSection {
    fn id(self) -> &'static str {
        match self {
            Self::File => "menu-section-file",
            Self::Edit => "menu-section-edit",
            Self::View => "menu-section-view",
            Self::Repository => "menu-section-repository",
            Self::Branch => "menu-section-branch",
            Self::Help => "menu-section-help",
        }
    }

    /// The id of this menu's button in the title bar's menu bar.
    pub(super) fn bar_id(self) -> &'static str {
        match self {
            Self::File => "menu-bar-file",
            Self::Edit => "menu-bar-edit",
            Self::View => "menu-bar-view",
            Self::Repository => "menu-bar-repository",
            Self::Branch => "menu-bar-branch",
            Self::Help => "menu-bar-help",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Edit => "Edit",
            Self::View => "View",
            Self::Repository => "Repository",
            Self::Branch => "Branch",
            Self::Help => "Help",
        }
    }
}
