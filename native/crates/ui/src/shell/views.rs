use super::{inspection::registration_label, *};
use crate::controls::{Octicon, menu_separator, metrics, octicon, toolbar_button};
use desktop_core::LocalAction;

const TOOLBAR_HEIGHT: f32 = metrics::TOOLBAR_HEIGHT;
const TOOLBAR_PADDING: f32 = 0.;
const TOOLBAR_GAP: f32 = 0.;
/// The toolbar's Menu button, where the title bar has no menu bar (macOS).
const MENU_WIDTH: f32 = if super::title_bar::TITLE_BAR { 0. } else { 50. };
const BRANCH_WIDTH: f32 = 230.;
/// A toolbar button clipped to its icon: 10px padding, the 16px icon, 10px padding.
const TOOLBAR_ICON_ONLY: f32 = 36.;

use crate::motion::{self, AnimationExt as _, Motion};

impl Shell {
    fn overlay(
        &self,
        overlay: Overlay,
        colors: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let repository_left = TOOLBAR_PADDING + MENU_WIDTH + TOOLBAR_GAP;
        // Desktop sizes the repository button, and its foldout, to the sidebar.
        let repository_width = self.settings.sidebar as f32;
        let branch_left = repository_left + repository_width + TOOLBAR_GAP;
        let sync_left = branch_left + BRANCH_WIDTH + TOOLBAR_GAP;
        let is_row_menu = overlay == Overlay::RowMenu;
        // Menus get menu semantics and arrow-key navigation.
        let is_menu = matches!(
            overlay,
            Overlay::RowMenu | Overlay::Menu | Overlay::SyncActions
        );
        let viewport = window.viewport_size();
        let toolbar_top = px(super::title_bar::chrome_top() + TOOLBAR_HEIGHT);
        let popup = match overlay {
            // In the menu bar, Desktop opens one menu pane under its button.
            Overlay::Menu if super::title_bar::TITLE_BAR => {
                let left = self
                    .menu_bar_layout(window)
                    .into_iter()
                    .find(|(section, _, _)| *section == self.menu_section)
                    .map_or(0., |(_, left, _)| left);
                // The overlay layer starts under the title bar (see below), so this is its top.
                Some((px(left), px(0.), px(270.)))
            }
            Overlay::Menu => Some((px(TOOLBAR_PADDING), toolbar_top, px(470.))),
            Overlay::Repositories => Some((px(repository_left), toolbar_top, px(repository_width))),
            Overlay::Worktrees => Some((px(repository_left), toolbar_top, px(394.))),
            Overlay::Branches => Some((px(branch_left), toolbar_top, px(400.))),
            // Desktop lists pull requests in the same foldout, under its second tab.
            Overlay::PullRequests => Some((px(branch_left), toolbar_top, px(480.))),
            Overlay::SyncActions => Some((px(sync_left), toolbar_top, px(210.))),
            // Desktop's filter options popover, under the button left of the changes filter.
            Overlay::ChangeListOptions => Some((
                px(8.),
                toolbar_top + px(metrics::TAB_BAR_HEIGHT + 8. + metrics::CONTROL_HEIGHT + 4.),
                px(260.),
            )),
            Overlay::RowMenu => self.dialog.row_menu.as_ref().map(|menu| {
                let position = menu.position;
                let max_top = (viewport.height - px(350.)).max(px(0.));
                (
                    position.x.max(px(0.)),
                    position.y.clamp(px(0.), max_top),
                    px(290.),
                )
            }),
            _ => None,
        };
        let is_popup = popup.is_some();
        let base_title =
            match overlay {
                Overlay::Menu => "Application menu",
                Overlay::Repositories => "Choose repository",
                Overlay::Branches => "Repository references",
                Overlay::PullRequests => "Pull requests",
                Overlay::GitHubTutorial => "GitHub tutorial",
                Overlay::CompareBranches => "Compare with branch",
                Overlay::MergeBranches => "Merge into current branch",
                Overlay::SquashBranches => "Squash and merge into current branch",
                Overlay::RebaseBranches => "Rebase current branch",
                Overlay::HistoryDestination => match self.dialog.history_destination.as_ref() {
                    Some(super::operations::HistoryDestination::Reorder { .. }) => {
                        "Reorder commits"
                    }
                    Some(super::operations::HistoryDestination::PullRebase { .. }) => {
                        "Review interactive rebase"
                    }
                    _ => "Cherry-pick commits",
                },
                Overlay::Worktrees => "Worktrees",
                Overlay::CreateWorktree => "New linked worktree",
                Overlay::MoveWorktree => "Move linked worktree",
                Overlay::RemoveWorktree => "Remove linked worktree?",
                Overlay::ChangeListOptions => "Change list options",
                Overlay::RowMenu => self
                    .dialog
                    .row_menu
                    .as_ref()
                    .map_or("Row actions", |menu| menu.title()),
                Overlay::ForgetMissing | Overlay::ForgetLocal => "Forget repository?",
                Overlay::RepositoryAlias => "Repository alias",
                // Desktop's names: Options on Windows and Linux, Settings on macOS.
                Overlay::Preferences if cfg!(target_os = "macos") => "Settings",
                Overlay::Preferences => "Options",
                Overlay::ConfirmLocal
                    if self.dialog.local_confirmation.as_ref().is_some_and(
                        |(_, request, _)| {
                            matches!(request.action, desktop_core::LocalAction::ApplyAssisted(_))
                        },
                    ) =>
                {
                    "Review proposed commits"
                }
                Overlay::ConfirmLocal
                    if self.dialog.local_confirmation.as_ref().is_some_and(
                        |(_, request, _)| {
                            matches!(request.action, desktop_core::LocalAction::UndoCommit)
                        },
                    ) =>
                {
                    "Undo commit"
                }
                Overlay::ConfirmLocal => "Confirm local Git action",
                Overlay::AssistedConsent => "Review proposal request",
                Overlay::CopilotSuggestion => self.suggestion_title(),
                Overlay::LocalTools => "Local repository actions",
                Overlay::Stashes => "Stashes",
                Overlay::StashFiles => "Stashed changes",
                Overlay::SyncActions => "Remote actions",
                Overlay::Remotes => "Repository settings",
                Overlay::PendingTags => "Pending remote tags",
                Overlay::RemoteEditor => "Edit repository remote",
                Overlay::Recovery => "Review interrupted Git write",
                Overlay::CommitIdentity => "Commit identity",
                Overlay::CreateLocal => "Create a new repository",
                Overlay::CloneLocal => "Clone a repository",
                Overlay::Credentials => "Sign in to Git",
                Overlay::Error => "Action could not be completed",
                Overlay::Quit => "Quit Desktop Native?",
                Overlay::About => "About Desktop Native",
            };
        // Desktop names the current branch in the choose-branch dialog titles.
        let title: SharedString = match overlay {
            Overlay::MergeBranches if self.inspection().is_some() => {
                format!("Merge into {}", self.current_branch_label()).into()
            }
            Overlay::SquashBranches if self.inspection().is_some() => {
                format!("Squash and merge into {}", self.current_branch_label()).into()
            }
            Overlay::RebaseBranches if self.inspection().is_some() => {
                format!("Rebase {}", self.current_branch_label()).into()
            }
            Overlay::ForgetMissing | Overlay::ForgetLocal => "Remove repository".into(),
            _ => SharedString::from(base_title.to_owned()),
        };
        let content = match overlay {
            Overlay::Menu => self.app_menu(colors, cx),
            Overlay::Repositories
            | Overlay::Branches
            | Overlay::CompareBranches
            | Overlay::MergeBranches
            | Overlay::SquashBranches
            | Overlay::RebaseBranches => self.picker(overlay, colors, cx),
            Overlay::PullRequests => div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(self.foldout_tabs(true, colors, cx))
                .child(
                    div()
                        .id("pull-requests-scroll")
                        .flex_1()
                        .min_h_0()
                        .scroll_y()
                        .p(px(10.))
                        .child(self.pull_requests_view(colors, cx)),
                )
                .into_any_element(),
            Overlay::GitHubTutorial => self.tutorial_view(colors, cx),
            Overlay::HistoryDestination => self.history_destination_view(colors, cx),
            Overlay::ForgetMissing | Overlay::ForgetLocal => {
                // Desktop's confirm-remove-repository: the path in a Ref chip.
                let registration = match overlay {
                    Overlay::ForgetMissing => self.missing_registration(),
                    _ => self.active.and_then(|id| self.registration(id)),
                };
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child(text!("The repository will be removed from Desktop Native:"))
                    .when_some(registration, |body, registration| {
                        body.child(crate::controls::ref_chip(
                            "remove-repository-path",
                            {
                                let path = registration.path.to_string_lossy();
                                path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
                            },
                            colors,
                        ))
                    })
                    .child(
                        div()
                            .text_color(colors.muted)
                            .child(text!("Its files stay on disk.")),
                    )
                    .into_any_element()
            }
            Overlay::RepositoryAlias => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(crate::controls::text_input(&self.search, colors).aria_label("Display name"))
                .child(
                    div()
                        .text_color(colors.muted)
                        .child(text!("Leave blank to use the folder name.")),
                )
                .into_any_element(),
            Overlay::Preferences => self.preferences(colors, cx),
            Overlay::Error => crate::controls::banner(
                "dialog-error",
                self.error.clone().unwrap_or_default(),
                crate::controls::BannerKind::Error,
                colors,
            )
            .into_any_element(),
            Overlay::ConfirmLocal => self.local_confirmation_view(),
            Overlay::AssistedConsent => self.assisted_consent_view(colors),
            Overlay::CopilotSuggestion => self.suggestion_view(colors, cx),
            Overlay::LocalTools => self.local_tools(colors, cx),
            Overlay::Stashes => self.stash_list_view(colors, cx),
            Overlay::StashFiles => self.stash_files_view(colors, cx),
            Overlay::SyncActions => self.sync_actions(colors, cx),
            Overlay::ChangeListOptions => self.change_list_options(colors, cx),
            Overlay::Worktrees => self.worktree_list_view(colors, cx),
            Overlay::CreateWorktree => self.create_worktree_view(colors),
            Overlay::MoveWorktree | Overlay::RemoveWorktree => self.edit_worktree_view(colors, cx),
            Overlay::RowMenu => self.row_menu_view(colors, cx),
            Overlay::Remotes => self.repository_settings_view(colors, cx),
            Overlay::PendingTags => self.pending_tags_view(colors, cx),
            Overlay::RemoteEditor => self.remote_editor_view(colors, cx),
            Overlay::Recovery => self.recovery_view(colors, cx),
            Overlay::CommitIdentity => self.commit_identity_view(colors, cx),
            Overlay::CreateLocal => self.create_local_view(colors, cx),
            Overlay::CloneLocal => self.clone_local_view(colors, cx),
            Overlay::Credentials => self.credential_view(colors, cx),
            Overlay::Quit => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(text!("A simulated operation is active."))
                .into_any_element(),
            Overlay::About => self.about_view(colors),
        };
        let primary = self.dialog_primary(overlay, colors, cx);
        let merge_operation = matches!(
            overlay,
            Overlay::MergeBranches | Overlay::SquashBranches | Overlay::RebaseBranches
        );
        let dismiss_only = primary.is_none() || primary_free(overlay);
        let width = match overlay {
            Overlay::PullRequests => 680.,
            Overlay::Preferences | Overlay::Remotes => 600.,
            _ => 520.,
        };
        let description = match overlay {
            Overlay::Branches => "Filter local branches, remote-tracking branches and tags.",
            Overlay::Repositories
            | Overlay::CompareBranches
            | Overlay::MergeBranches
            | Overlay::SquashBranches
            | Overlay::RebaseBranches => "Filter the list, then tab to an item.",
            Overlay::Error => "Review the error and close this dialog to continue.",
            _ => "Press Escape to close.",
        };
        let frame = div()
            .id("dialog")
            .role(if is_menu {
                Role::Menu
            } else if overlay == Overlay::Error {
                Role::AlertDialog
            } else {
                Role::Dialog
            })
            .aria_label(title.clone())
            .aria_description(description)
            .a11y_synthetic_children(|tree| tree.parent_node().set_modal())
            .track_focus(&self.overlay_focus)
            .tab_group()
            .when(!is_popup, |dialog| {
                dialog.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter"
                        && !event.keystroke.modifiers.modified()
                        && this.overlay_focus.is_focused(window)
                    {
                        this.confirm_dialog(window, cx);
                        cx.stop_propagation();
                    }
                }))
            })
            .when(is_menu, |menu| {
                menu.on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if this.overlay == Some(Overlay::Menu)
                        && !event.keystroke.modifiers.modified()
                        && this.menu_key(event.keystroke.key.as_str(), window, cx)
                    {
                        cx.stop_propagation();
                        return;
                    }
                    match event.keystroke.key.as_str() {
                        "down" => window.focus_next(cx),
                        "up" => window.focus_prev(cx),
                        "escape" => this.dismiss(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
            })
            .flex()
            .flex_col()
            .overflow_hidden()
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .text_color(colors.text)
            .shadow_lg()
            .occlude();
        let frame = match popup {
            // Desktop's foldout: anchored under its toolbar button, square, without a header.
            Some((left, top, popup_width)) => {
                let popup_width =
                    popup_width.min((viewport.width - px(2. * TOOLBAR_PADDING)).max(px(0.)));
                frame
                    .absolute()
                    .top(top)
                    .left(left.min((viewport.width - popup_width).max(px(0.))))
                    .w(popup_width)
                    // Desktop's repository and branch foldouts reach the bottom of the window.
                    .map(|foldout| {
                        let room = (viewport.height - top).max(px(0.));
                        if matches!(
                            overlay,
                            Overlay::Repositories | Overlay::Branches | Overlay::PullRequests
                        ) {
                            foldout.h(room)
                        } else {
                            foldout.max_h(px(if is_row_menu { 460. } else { 560. }).min(room))
                        }
                    })
                    .when(is_row_menu, |menu| menu.rounded(px(4.)).p_1().gap_2())
                    .when(
                        !is_menu
                            && !matches!(
                                overlay,
                                Overlay::Repositories | Overlay::Branches | Overlay::PullRequests
                            ),
                        |foldout| foldout.p_2().gap_2(),
                    )
                    .child(
                        div()
                            .id("dialog-content")
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .overflow_hidden()
                            .child(content),
                    )
            }
            // Desktop's dialog: header with title and close, scrolling body, button footer.
            None => frame
                .w(px(width))
                .max_w(viewport.width - px(32.))
                .max_h((viewport.height - px(64.)).max(px(120.)))
                .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                // Desktop's About has no title bar: its heading is in the content.
                .when(overlay != Overlay::About, |frame| {
                    frame.child(
                        div()
                            .id("dialog-title")
                            .role(Role::Heading)
                            .aria_level(1)
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_4()
                            .py(px(10.))
                            .border_b_1()
                            .border_color(colors.border)
                            .bg(colors.surface_alt)
                            .when(overlay == Overlay::Error, |header| {
                                header.child(octicon(Octicon::STOP, colors.alert))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .type_title()
                                    .child(text!(title)),
                            )
                            .child(crate::controls::icon_button(
                                "dialog-dismiss",
                                "Close",
                                Octicon::X,
                                !self.quitting,
                                false,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.policy.resolve(false);
                                    this.dismiss(window, cx);
                                }),
                            )),
                    )
                })
                .child(
                    div()
                        .id("dialog-content")
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .scroll_y()
                        .when_some(self.dialog_notice(overlay), |body, notice| {
                            body.child(crate::controls::banner(
                                "dialog-notice",
                                notice,
                                crate::controls::BannerKind::Info,
                                colors,
                            ))
                        })
                        .child(content),
                )
                .child(
                    div()
                        .id("dialog-footer")
                        .flex_none()
                        .flex()
                        .justify_end()
                        .items_center()
                        // Desktop's footer: --spacing-double around, --spacing-half between.
                        .gap(px(5.))
                        .p(px(20.))
                        .border_t_1()
                        .border_color(colors.border)
                        // Desktop's merge dialog stacks the status over one full-width
                        // DropdownSelectButton, with no Cancel.
                        .when(merge_operation, |footer| footer.flex_col().items_stretch())
                        .when_some(
                            self.merge_choice_status(overlay),
                            |footer, (status, ready)| {
                                footer.child(
                                    div()
                                        .id("merge-status")
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .type_small()
                                        .child(octicon(
                                            if ready { Octicon::CHECK } else { Octicon::INFO },
                                            if ready {
                                                colors.status_new
                                            } else {
                                                colors.muted
                                            },
                                        ))
                                        .child(div().min_w_0().child(gpui::Text::new(
                                            ElementId::from("merge-status-text"),
                                            SharedString::from(status),
                                        ))),
                                )
                            },
                        )
                        .when(merge_operation, |footer| {
                            footer.child(self.merge_operation_button(overlay, colors, cx))
                        })
                        .when(!merge_operation, |footer| {
                            let close = cx.listener(|this, _, window, cx| {
                                this.policy.resolve(false);
                                this.dismiss(window, cx);
                            });
                            let label = if dismiss_only { "Close" } else { "Cancel" };
                            // Desktop's About closes with its default (blue) button.
                            let close = if overlay == Overlay::About {
                                crate::controls::primary_button(
                                    "dialog-close",
                                    label,
                                    !self.quitting,
                                    colors,
                                    close,
                                )
                            } else {
                                button("dialog-close", label, !self.quitting, colors, close)
                            };
                            footer.children(primary).child(
                                close
                                    .flex_none()
                                    .min_w(px(DIALOG_BUTTON_MIN_WIDTH))
                                    .justify_center(),
                            )
                        }),
                ),
        };
        // A menu of the menu bar leaves the bar uncovered, so the pointer can move across the
        // other menus and the window can still be dragged by its caption.
        let below_title_bar = overlay == Overlay::Menu && super::title_bar::TITLE_BAR;
        let dim = self.overlay_background(window);
        // Desktop dims everything under the toolbar while a toolbar foldout is open, and
        // everything under the title bar while one of its menus is.
        let foldout = matches!(
            overlay,
            Overlay::Menu
                | Overlay::Repositories
                | Overlay::Worktrees
                | Overlay::Branches
                | Overlay::PullRequests
                | Overlay::SyncActions
        );
        // Desktop zooms a dialog in from three quarters of its size. Here it rises into place
        // on the same curve while it fades in.
        let frame = if is_popup {
            frame.into_any_element()
        } else {
            const ZOOM: Motion = Motion::new(250, motion::EASE_OUT_BACK);
            const FADE: Motion = Motion::new(100, motion::EASE_IN);
            const RISE: f32 = 24.;
            frame
                .relative()
                .with_animation(
                    ("dialog-enter", overlay as usize),
                    gpui::Animation::new(ZOOM.total()),
                    |frame, done| {
                        let time = ZOOM.total().mul_f32(done);
                        frame
                            .top(px(RISE * (1. - ZOOM.at(time))))
                            .opacity(FADE.at(time))
                    },
                )
                .into_any_element()
        };
        div()
            .id("overlay")
            .absolute()
            .when(below_title_bar, |layer| {
                layer
                    .top(px(super::title_bar::TITLE_BAR_HEIGHT))
                    .left_0()
                    .right_0()
                    .bottom_0()
            })
            .when(!below_title_bar, |layer| layer.size_full())
            .flex()
            .occlude()
            .when(!is_popup, |layer| layer.items_center().justify_center())
            .when(is_popup, |layer| {
                layer.child(
                    div()
                        .id("dismiss-toolbar-popup")
                        .absolute()
                        .size_full()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
                        )
                        .when(is_row_menu, |layer| {
                            layer.on_mouse_down(
                                MouseButton::Right,
                                cx.listener(|this, _, window, cx| this.dismiss(window, cx)),
                            )
                        })
                        .when(foldout, |layer| {
                            layer.child(
                                div()
                                    .absolute()
                                    .top(if below_title_bar { px(0.) } else { toolbar_top })
                                    .left_0()
                                    .right_0()
                                    .bottom_0()
                                    .bg(dim),
                            )
                        }),
                )
            })
            .child(frame)
            .into_any_element()
    }

    /// Desktop's `--overlay-background-color`, behind dialogs and toolbar foldouts.
    fn overlay_background(&self, window: &Window) -> gpui::Hsla {
        gpui::black().opacity(if self.is_dark(window) { 0.5 } else { 0.4 })
    }

    /// The dimmed window behind a dialog, which fades with it but stays from one dialog to
    /// the next.
    fn dialog_backdrop(&self, window: &Window) -> impl IntoElement + use<> {
        const FADE: Motion = Motion::new(100, motion::EASE_IN);
        let background = self.overlay_background(window);
        let backdrop = move || {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(background)
                .into_any_element()
        };
        motion::presence(
            "dialog-backdrop",
            self.overlay
                .filter(|overlay| !overlay.is_popup())
                .map(|_| ((), backdrop())),
            FADE.total(),
            FADE.total(),
            move |_| backdrop(),
            |backdrop, phase| {
                let opacity = match phase {
                    motion::Phase::Entering(time) => FADE.at(time),
                    motion::Phase::Leaving(time) => 1. - FADE.at(time),
                };
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .opacity(opacity)
                    .child(backdrop)
            },
        )
    }

    /// The default action of a dialog: shown first in its footer, and run by Enter.
    pub(super) fn dialog_action(&self, overlay: Overlay, cx: &App) -> Option<DialogAction> {
        let action = |id, label, enabled, run| {
            Some(DialogAction {
                id,
                label,
                enabled,
                run,
            })
        };
        let filled = |input: &Entity<InputState>| !input.read(cx).value().trim().is_empty();
        match overlay {
            // Desktop's Repository settings save from the footer; the port's Remote and Git
            // config tabs act through their own buttons.
            Overlay::Remotes => {
                if self.settings_tab != super::repository_settings::SettingsTab::IgnoredFiles {
                    return None;
                }
                action(
                    "save-ignore-file",
                    "Save",
                    self.ignore_file_savable(),
                    |this, window, cx| this.save_ignore_file(window, cx),
                )
            }
            // Desktop's Options keep what changed only on Save.
            Overlay::Preferences => action("save-preferences", "Save", true, |this, window, cx| {
                if !this.keep_integrations(cx) {
                    this.section = Section::Integrations;
                    cx.notify();
                    return;
                }
                this.saved_preferences = None;
                this.queue_save(window, cx);
                this.dismiss(window, cx);
            }),
            Overlay::MergeBranches | Overlay::SquashBranches | Overlay::RebaseBranches => action(
                "confirm-merge-branch",
                match overlay {
                    Overlay::SquashBranches => "Squash and merge",
                    Overlay::RebaseBranches => "Rebase",
                    _ => "Create a merge commit",
                },
                self.merge_choice_status(overlay)
                    .is_some_and(|(_, ready)| ready),
                |this, window, cx| this.confirm_merge_choice(window, cx),
            ),
            Overlay::CopilotSuggestion => {
                let (label, enabled) = self.conflict_review_apply_action()?;
                action(
                    "confirm-local-action",
                    label,
                    enabled,
                    |this, window, cx| this.apply_selected_conflicts(window, cx),
                )
            }
            Overlay::ConfirmLocal => action(
                "confirm-local-action",
                self.dialog
                    .local_confirmation
                    .as_ref()
                    .and_then(|(_, request, _)| local_action_label(&request.action))
                    .unwrap_or("Run local action"),
                self.dialog.local_confirmation.is_some(),
                |this, window, cx| this.execute_local(window, cx),
            ),
            Overlay::ForgetMissing | Overlay::ForgetLocal => action(
                "confirm-forget-repository",
                "Remove",
                !self.registration_edit
                    && match overlay {
                        Overlay::ForgetMissing => self.missing_registration().is_some(),
                        _ => self.active.and_then(|id| self.registration(id)).is_some(),
                    },
                |this, window, cx| this.forget_missing(window, cx),
            ),
            Overlay::RepositoryAlias => action(
                "save-repository-alias",
                "Save",
                !self.registration_edit,
                |this, window, cx| this.save_repository_alias(window, cx),
            ),
            Overlay::CreateLocal => action(
                "initialize-local",
                "Create repository",
                self.activity().idle() && self.create_destination(cx).is_ok(),
                |this, window, cx| this.create_local(window, cx),
            ),
            Overlay::CloneLocal => action(
                "clone-local-run",
                "Clone",
                self.activity().idle()
                    && !self.clone_github_tab
                    && filled(&self.search)
                    && filled(&self.local_optional),
                |this, window, cx| this.clone_local(window, cx),
            ),
            Overlay::CreateWorktree => action(
                "create-linked-worktree",
                "Create linked worktree",
                filled(&self.search)
                    && filled(&self.local_optional)
                    && self.activity().idle()
                    && self
                        .inspection()
                        .is_some_and(|inspection| inspection.status.head.is_some()),
                |this, window, cx| this.create_linked_worktree(window, cx),
            ),
            Overlay::AssistedConsent => action(
                "request-assisted-plan",
                "Request proposal",
                self.dialog.assisted_cancel.is_none(),
                |this, window, cx| this.request_assisted_proposal(window, cx),
            ),
            Overlay::Credentials => action(
                "credential-session",
                "Sign in",
                self.credentials_ready(cx),
                |this, window, cx| {
                    let remember = this
                        .dialog
                        .credential_dialog
                        .as_ref()
                        .is_some_and(|dialog| dialog.remember);
                    this.submit_credentials(remember, window, cx)
                },
            ),
            Overlay::CommitIdentity => action(
                "assign-managed-identity",
                "Use managed identity…",
                matches!(self.dialog.identity_settings, Some(Ok(_))),
                |this, window, cx| this.assign_managed_identity(window, cx),
            ),
            Overlay::Quit => action(
                "confirm-quit",
                if cfg!(target_os = "macos") {
                    "Quit"
                } else {
                    "Exit"
                },
                true,
                |this, window, cx| {
                    this.policy.resolve(true);
                    this.finish(window, cx);
                },
            ),
            _ => None,
        }
    }

    fn dialog_primary(
        &self,
        overlay: Overlay,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let action = self.dialog_action(overlay, cx)?;
        let run = action.run;
        Some(
            crate::controls::primary_button(
                action.id,
                action.label,
                action.enabled,
                colors,
                cx.listener(move |this, _, window, cx| run(this, window, cx)),
            )
            .flex_none()
            .min_w(px(DIALOG_BUTTON_MIN_WIDTH))
            .justify_center()
            .into_any_element(),
        )
    }

    /// Runs the open dialog's default action, as Enter does in Desktop's dialogs.
    pub(super) fn confirm_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlay else {
            return;
        };
        if let Some(action) = self.dialog_action(overlay, cx)
            && action.enabled
        {
            (action.run)(self, window, cx);
        }
    }

    pub(super) fn missing_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let enabled = self.overlay.is_none()
            && self.folder_prompt.is_none()
            && !self.registration_edit
            && !self.quitting;
        let name = self
            .missing_registration()
            .map(super::inspection::registration_label)
            .unwrap_or_else(|| "this repository".into());
        // Desktop's missing-repository view: a centred title, where it was last seen with a
        // "Check again" link, and a row of buttons.
        div()
            .id("missing-repository-view")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(20.))
            .p(px(40.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .max_w(px(560.))
                    .child(
                        div()
                            .id("missing-title")
                            .role(Role::Heading)
                            .type_heading()
                            .child(text!(format!("Can't find \"{name}\""))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .justify_center()
                            .gap_1()
                            .text_color(colors.muted)
                            .when_some(self.missing_registration(), |details, registration| {
                                details.child(text!("It was last seen at")).child(
                                    div()
                                        .font_family(if cfg!(windows) {
                                            "Consolas"
                                        } else {
                                            "Menlo"
                                        })
                                        .text_color(colors.text)
                                        .child(text!(format!(
                                            "{}.",
                                            registration.path.to_string_lossy()
                                        ))),
                                )
                            })
                            .child(crate::controls::link_button(
                                "retry-missing",
                                "Check again.",
                                self.command_enabled(Command::Refresh),
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.run(Command::Refresh, window, cx)
                                }),
                            )),
                    ),
            )
            .child(div().flex().flex_wrap().justify_center().gap_2().when(
                self.missing_registration().is_some(),
                |row| {
                    row.child(crate::controls::primary_button(
                        "locate-missing",
                        "Locate…",
                        enabled,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            if let Some(registration) = this.missing_registration().cloned()
                                && this.command_enabled(Command::Browse)
                                && this.overlay.is_none()
                            {
                                this.open_folder(
                                    RepositoryFolder::Picker(Some(registration)),
                                    window,
                                    cx,
                                );
                            }
                        }),
                    ))
                    .child(button(
                        "reclone-missing",
                        "Clone again",
                        enabled,
                        colors,
                        cx.listener(|this, _, window, cx| this.open_reclone(window, cx)),
                    ))
                    .when(
                        self.missing_registration()
                            .is_some_and(Registration::can_open_main),
                        |row| {
                            row.child(button(
                                "open-main-worktree",
                                "Open main worktree",
                                enabled,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    if let Some(registration) = this.missing_registration().cloned()
                                        && this.command_enabled(Command::Browse)
                                        && this.overlay.is_none()
                                    {
                                        this.open_folder(
                                            RepositoryFolder::Main(registration),
                                            window,
                                            cx,
                                        );
                                    }
                                }),
                            ))
                        },
                    )
                    .child(button(
                        "forget-missing",
                        "Remove",
                        enabled,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            if this.missing_registration().is_some()
                                && this.command_enabled(Command::Browse)
                                && this.overlay.is_none()
                            {
                                this.open(Overlay::ForgetMissing, window, cx);
                            }
                        }),
                    ))
                },
            ))
            .into_any_element()
    }

    fn picker(&self, overlay: Overlay, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        use crate::controls::{Octicon, list_header, list_row, octicon};
        let query = self.search.read(cx).value().to_lowercase();
        let repositories = overlay == Overlay::Repositories;
        let merging = matches!(
            overlay,
            Overlay::MergeBranches | Overlay::SquashBranches | Overlay::RebaseBranches
        );
        let comparing = overlay == Overlay::CompareBranches || merging;
        let detail = |text: String| {
            div()
                .flex_none()
                .max_w(px(160.))
                .truncate()
                .type_small()
                .text_color(colors.muted)
                .child(gpui::Text::new_inaccessible(text.into()))
        };
        let name = |text: String| {
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(gpui::Text::new_inaccessible(text.into()))
        };
        let empty = |message: &'static str| {
            div()
                .flex_none()
                .p(px(20.))
                .flex()
                .justify_center()
                .text_color(colors.muted)
                .child(text!(message))
        };
        let mut list = div().id("picker-items").role(Role::List).flex().flex_col();
        if repositories {
            {
                let access = &self.services.repositories;
                let matching: Vec<&Registration> = access
                    .registrations
                    .iter()
                    .filter(|registration| {
                        let label = registration_label(registration);
                        let path = registration.path.to_string_lossy();
                        label.to_lowercase().contains(&query)
                            || path.to_lowercase().contains(&query)
                    })
                    .collect();
                let groups = self.group_repositories(&matching, access.registrations.len());
                for (group_index, (group, rows)) in groups.iter().enumerate() {
                    list = list.child(list_header(
                        ("repository-group", group_index),
                        group.label().to_owned(),
                        colors,
                    ));
                    for registration in rows {
                        let id = registration.id;
                        let path = registration.path.to_string_lossy().into_owned();
                        let missing = self.unavailable_repositories.contains(&id);
                        let description = if missing {
                            format!("{path} · Unavailable")
                        } else {
                            path.clone()
                        };
                        let label = registration_label(registration);
                        let selected = self.active == Some(id);
                        let menu_open = self
                            .dialog
                            .repository_menu
                            .filter(|(open, _)| *open == id)
                            .map(|(_, at)| at);
                        if let Some(at) = menu_open {
                            list = list.child(self.repository_row_menu(
                                id,
                                label.to_string(),
                                registration.path.clone(),
                                selected && !missing,
                                at,
                                colors,
                                cx,
                            ));
                        }
                        list = list.child(
                            list_row(
                                ("repository-choice", id.0 as usize),
                                label.clone(),
                                selected,
                                true,
                                colors,
                                cx.listener(move |this, _, window, cx| {
                                    this.dismiss(window, cx);
                                    this.load(id, window, cx);
                                }),
                            )
                            .aria_description(description.clone())
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        this.dialog.repository_menu = Some((id, event.position));
                                        window.focus(&this.pointer_menu_focus, cx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    },
                                ),
                            )
                            .child(octicon(
                                if missing {
                                    Octicon::ALERT
                                } else {
                                    Octicon::REPO
                                },
                                if missing { colors.alert } else { colors.muted },
                            ))
                            .when(missing, |row| row.text_color(colors.muted))
                            .child(name(label.to_string()))
                            .when(missing, |row| row.child(detail("Unavailable".to_owned())))
                            .child(repository_indicators(
                                self.repository_row_indicators(id),
                                colors,
                            ))
                            // Desktop shows the path in the row's tooltip.
                            .tooltip({
                                let tip = format!(
                                    "{label}\n{}",
                                    path.strip_prefix(r"\\?\").unwrap_or(&path)
                                );
                                move |window, cx| crate::controls::tooltip(tip.clone(), window, cx)
                            }),
                        );
                    }
                }
                if groups.is_empty() {
                    list = list.child(if access.registrations.is_empty() {
                        empty("Open a Git folder to add it here.").into_any_element()
                    } else {
                        crate::controls::blankslate(
                            "no-repository-match",
                            crate::illustrations::empty_no_repo(),
                            "Sorry, I can't find that repository",
                            None,
                            colors,
                        )
                        .into_any_element()
                    });
                }
            }
        } else if let Some(inspection) = self.inspection() {
            let mut references: Vec<_> = inspection
                .refs
                .iter()
                .enumerate()
                .filter(|(_, reference)| {
                    !comparing
                        || (reference.symbolic_target.is_none()
                            && (reference.name.starts_with("refs/heads/")
                                || reference.name.starts_with("refs/remotes/"))
                            && inspection.status.branch.as_ref().is_none_or(|branch| {
                                reference.name.strip_prefix("refs/heads/") != Some(branch.as_str())
                            }))
                })
                .filter(|(_, reference)| reference.name.to_lowercase().contains(&query))
                .collect();
            // Desktop's groups: the default branch, recent branches, then every other
            // branch, remote-only branches after the local ones. The port adds tags.
            let default_branch = desktop_core::default_branch(&inspection.refs);
            references.retain(|(_, reference)| {
                desktop_core::listed_in_branch_foldout(reference, &inspection.refs)
            });
            let reference_section = |name: &str| {
                if default_branch.as_deref() == Some(name) {
                    (0, 0)
                } else if name.starts_with("refs/heads/") {
                    match inspection
                        .recent_branches
                        .iter()
                        .position(|recent| recent == name)
                    {
                        Some(rank) => (1, rank),
                        None => (2, 0),
                    }
                } else if name.starts_with("refs/remotes/") {
                    (2, 1)
                } else if name.starts_with("refs/tags/") {
                    (3, 0)
                } else {
                    (4, 0)
                }
            };
            references.sort_by_key(|(_, reference)| reference_section(&reference.name));
            let matched = !references.is_empty();
            let headings = [
                "Default branch",
                "Recent branches",
                "Other branches",
                "Tags",
                "Other references",
            ];
            let mut section = None;
            for (index, reference) in references {
                let group = reference_section(&reference.name).0;
                if section != Some(group) {
                    list = list.child(list_header(
                        ("reference-section", group),
                        headings[group],
                        colors,
                    ));
                    section = Some(group);
                }
                let icon = if reference.name.starts_with("refs/tags/") {
                    Octicon::TAG
                } else if reference.name.starts_with("refs/remotes/") {
                    Octicon::GLOBE
                } else {
                    Octicon::GIT_BRANCH
                };
                if comparing {
                    let name_ref = reference.name.clone();
                    let label = name_ref
                        .strip_prefix("refs/heads/")
                        .or_else(|| name_ref.strip_prefix("refs/remotes/"))
                        .unwrap_or(&name_ref)
                        .to_owned();
                    let selected = if merging {
                        self.dialog
                            .merge_choice
                            .as_ref()
                            .is_some_and(|choice| choice.name == name_ref)
                    } else {
                        self.compared_branch(cx).as_deref() == Some(name_ref.as_str())
                    };
                    list = list.child(
                        list_row(
                            (
                                if overlay == Overlay::RebaseBranches {
                                    "rebase-branch"
                                } else if merging {
                                    "merge-branch"
                                } else {
                                    "comparison-branch"
                                },
                                index,
                            ),
                            label.clone(),
                            selected,
                            true,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                if merging {
                                    this.choose_merge_branch(&name_ref, window, cx);
                                } else {
                                    this.start_comparison(&name_ref, window, cx);
                                }
                            }),
                        )
                        .aria_description(reference.name.clone())
                        .child(octicon(icon, colors.muted))
                        .child(name(label))
                        .child(detail(reference.committed_at.map_or_else(
                            || reference.object.short().to_string(),
                            |then| crate::time::relative(then, crate::time::now()),
                        ))),
                    );
                    continue;
                }
                let local_branch = reference.name.strip_prefix("refs/heads/");
                let label = local_branch
                    .or_else(|| reference.name.strip_prefix("refs/remotes/"))
                    .or_else(|| reference.name.strip_prefix("refs/tags/"))
                    .unwrap_or(&reference.name)
                    .to_owned();
                let current = local_branch
                    .is_some_and(|branch| inspection.status.branch.as_deref() == Some(branch));
                let checkout = reference
                    .worktree
                    .as_ref()
                    .map(|path| format!("Checked out at {path}"));
                let switchable = inspection.operation.is_none()
                    && checkout.is_none()
                    && local_branch.is_some()
                    && !current;
                let dirty = !inspection.status.changes.is_empty();
                let remote_branch = inspection.operation.is_none()
                    && reference.name.starts_with("refs/remotes/")
                    && reference.symbolic_target.is_none();
                let publishable =
                    inspection.operation.is_none() && reference.name.starts_with("refs/tags/");
                let expanded =
                    self.dialog.expanded_reference.as_deref() == Some(reference.name.as_str());
                let target = reference.clone();
                let description = [
                    Some(format!("{} · {}", reference.name, reference.object.short())),
                    reference
                        .upstream
                        .as_ref()
                        .map(|upstream| format!("Tracks {upstream}")),
                    checkout.clone(),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
                let toggle_name = reference.name.clone();
                // Desktop shows when each branch was last committed to.
                let side = if checkout.is_some() && !current {
                    Some("In another worktree".to_owned())
                } else if let Some(then) = reference.committed_at {
                    Some(crate::time::relative(then, crate::time::now()))
                } else if current {
                    None
                } else if local_branch.is_some() {
                    reference.upstream.clone()
                } else {
                    Some(reference.object.short().to_string())
                };
                let mut row = list_row(
                    ("switch-reference", index),
                    label.clone(),
                    current,
                    switchable || current,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.preview_switch(target.clone(), dirty, window, cx)
                    }),
                )
                .aria_description(description)
                .child(if current {
                    octicon(Octicon::CHECK, colors.text)
                } else {
                    octicon(icon, colors.text)
                })
                .child(name(label.clone()))
                .when_some(side, |row, text| row.child(detail(text)));
                if !switchable && !current {
                    // Disabled only for switching: keep the name readable.
                    row = row.opacity(0.8);
                }
                // Desktop's drag-to-merge: drag a branch onto the current branch.
                if current {
                    row = row
                        .drag_over::<DraggedBranch>(move |style, _, _, _| {
                            style
                                .bg(colors.selected)
                                .border_1()
                                .border_color(colors.accent)
                        })
                        .on_drop(cx.listener(|this, dragged: &DraggedBranch, window, cx| {
                            this.merge_dropped_branch(&dragged.name, window, cx)
                        }));
                } else if (local_branch.is_some() || remote_branch)
                    && inspection.status.branch.is_some()
                {
                    let dragged = DraggedBranch {
                        name: reference.name.clone(),
                        label: label.clone(),
                        into: inspection.status.branch.clone().unwrap_or_default(),
                        colors,
                    };
                    row = row.on_drag(dragged, |dragged, _, _, cx| cx.new(|_| dragged.clone()));
                }
                let menu_name = reference.name.clone();
                row = row
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            this.dialog.expanded_reference = Some(menu_name.clone());
                            this.reference_menu_at = Some(event.position);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    // Desktop has no per-row button: the context menu opens with a right
                    // click, the Menu key or Shift+F10, below the row.
                    .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                        let keys = &event.keystroke;
                        if keys.key == "menu" || (keys.key == "f10" && keys.modifiers.shift) {
                            this.dialog.expanded_reference = Some(toggle_name.clone());
                            this.reference_menu_at = None;
                            cx.stop_propagation();
                            cx.notify();
                        }
                    }));
                let renaming = self
                    .dialog
                    .branch_rename
                    .as_ref()
                    .filter(|(renamed, _, _)| renamed.name == reference.name);
                if let Some((_, field, _)) = renaming {
                    // Desktop's rename: the row turns into a name field; Enter renames and
                    // Escape keeps the old name.
                    list = list.child(
                        div()
                            .id(("rename-reference", index))
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(10.))
                            .py_1()
                            .child(octicon(icon, colors.muted))
                            .child(
                                div().flex_1().min_w_0().child(
                                    crate::controls::text_input(field, colors)
                                        .aria_label(format!("New name for {label}")),
                                ),
                            )
                            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                                if event.keystroke.key == "escape" {
                                    this.dialog.branch_rename = None;
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            })),
                    );
                } else {
                    list = list.child(row);
                }
                if expanded {
                    let close = cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                        this.dialog.expanded_reference = None;
                        cx.notify();
                    });
                    // Each item closes the menu, then runs its action.
                    let item = |id: (&'static str, usize),
                                label: &'static str,
                                enabled: bool,
                                danger: bool,
                                action: ShellAction| {
                        crate::controls::menu_item(
                            id,
                            label,
                            enabled,
                            colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dialog.expanded_reference = None;
                                action(this, window, cx);
                                cx.notify();
                            }),
                        )
                        .when(danger, |item| item.text_color(colors.alert))
                    };
                    let copied = label.clone();
                    let stash_target = reference.clone();
                    let checkout_remote = reference.clone();
                    let track_remote = reference.clone();
                    let delete_remote = reference.clone();
                    let tag = reference.clone();
                    let rename_target = reference.clone();
                    let delete_target = reference.clone();
                    let local = local_branch.is_some() && inspection.operation.is_none();
                    let deletable = local && !current && checkout.is_none();
                    let mut menu = div()
                        .id(("reference-action-strip", index))
                        .role(Role::Menu)
                        .aria_label(format!("Actions for {label}"))
                        .occlude()
                        .w(px(250.))
                        .py_1()
                        .flex()
                        .flex_col()
                        .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                        .border_1()
                        .border_color(colors.border_strong)
                        .bg(colors.background)
                        .shadow_lg()
                        .on_mouse_down_out(close)
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                            if event.keystroke.key == "escape" {
                                this.dialog.expanded_reference = None;
                                cx.stop_propagation();
                                cx.notify();
                            }
                        }))
                        .child(item(
                            ("copy-reference-name", index),
                            if publishable {
                                "Copy tag name"
                            } else {
                                "Copy branch name"
                            },
                            true,
                            false,
                            Box::new(move |_, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    copied.clone(),
                                ))
                            }),
                        ));
                    if local {
                        let delete_label = label.clone();
                        menu = menu
                            .child(menu_separator(colors))
                            .child(item(
                                ("rename-branch", index),
                                "Rename…",
                                checkout.is_none() || current,
                                false,
                                Box::new(move |this, window, cx| {
                                    this.start_branch_rename(rename_target.clone(), window, cx)
                                }),
                            ))
                            .child(item(
                                ("delete-branch", index),
                                "Delete…",
                                deletable,
                                true,
                                Box::new(move |this, window, cx| {
                                    this.confirm_local(
                                        LocalAction::DeleteBranch(delete_target.clone()),
                                        format!(
                                            "Delete local branch {delete_label} if Git confirms it is merged and unused."
                                        ),
                                        window,
                                        cx,
                                    )
                                }),
                            ));
                    }
                    if switchable && dirty {
                        menu = menu.child(menu_separator(colors)).child(item(
                            ("stash-switch-reference", index),
                            "Stash and switch…",
                            true,
                            false,
                            Box::new(move |this, window, cx| {
                                this.preview_stash_switch(stash_target.clone(), window, cx)
                            }),
                        ));
                    }
                    if remote_branch {
                        menu = menu
                            .child(menu_separator(colors))
                            .child(item(
                                ("checkout-remote-branch", index),
                                "Check out tracking branch…",
                                !dirty,
                                false,
                                Box::new(move |this, window, cx| {
                                    this.confirm_local(
                                        LocalAction::CheckoutTracking(checkout_remote.clone()),
                                        format!(
                                            "Create and check out a local branch tracking {} at {}.",
                                            checkout_remote.name,
                                            checkout_remote.object.short()
                                        ),
                                        window,
                                        cx,
                                    )
                                }),
                            ))
                            .child(item(
                                ("restore-tracking", index),
                                "Track from current branch…",
                                inspection.status.branch.is_some(),
                                false,
                                Box::new(move |this, window, cx| {
                                    this.confirm_local(
                                        LocalAction::SetUpstream(track_remote.clone()),
                                        format!(
                                            "Set the current branch's upstream to {}.",
                                            track_remote.name
                                        ),
                                        window,
                                        cx,
                                    )
                                }),
                            ))
                            .child(menu_separator(colors))
                            .child(item(
                                ("delete-remote-branch", index),
                                "Delete remote branch…",
                                true,
                                true,
                                Box::new(move |this, window, cx| {
                                    this.preview_remote_ref(
                                        desktop_core::RemoteRefEdit::DeleteBranch(delete_remote.clone()),
                                        window,
                                        cx,
                                    )
                                }),
                            ));
                    }
                    if publishable {
                        menu = menu.child(menu_separator(colors)).child(item(
                            ("publish-tag", index),
                            "Publish tag…",
                            true,
                            false,
                            Box::new(move |this, window, cx| {
                                this.preview_remote_ref(
                                    desktop_core::RemoteRefEdit::PublishTag {
                                        tag: tag.clone(),
                                        remote: None,
                                    },
                                    window,
                                    cx,
                                )
                            }),
                        ));
                    }
                    list = list.child(
                        gpui::deferred(
                            gpui::anchored()
                                .when_some(self.reference_menu_at, |menu, at| menu.position(at))
                                .snap_to_window_with_margin(px(8.))
                                .child(menu),
                        )
                        .with_priority(1),
                    );
                }
            }
            if !matched {
                list = list.child(crate::controls::blankslate(
                    "no-branch-match",
                    crate::illustrations::empty_no_branches(),
                    "Sorry, I can't find that branch",
                    None,
                    colors,
                ));
            }
        }
        let foldout = !comparing;
        let footer = |id: &'static str| {
            div()
                .id(id)
                .flex_none()
                .flex()
                .flex_wrap()
                .gap_2()
                .p(px(10.))
                .border_t_1()
                .border_color(colors.border)
                .bg(colors.surface_alt)
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .when(
                overlay == Overlay::Branches && self.pull_requests_available(),
                |picker| picker.child(self.foldout_tabs(false, colors, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when(foldout, |row| row.p(px(10.)))
                    .when(!foldout, |row| row.pb(px(10.)))
                    .child(
                        div().flex_1().min_w_0().child(
                            crate::controls::text_input(&self.search, colors)
                                .prefix(octicon(Octicon::SEARCH, colors.muted).size(px(14.)))
                                .aria_label(if repositories {
                                    "Filter repositories"
                                } else {
                                    "Filter references"
                                }),
                        ),
                    )
                    .when(repositories, |row| {
                        row.child(self.add_repository_button(colors, cx))
                    })
                    .when(
                        overlay == Overlay::Branches && self.inspection().is_some(),
                        |row| {
                            row.child(button(
                                "picker-new-branch",
                                "New branch",
                                self.activity().idle(),
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.open_local_tools(window, cx)
                                }),
                            ))
                        },
                    ),
            )
            .child(
                list.border_t_1()
                    .border_color(colors.border)
                    .when(foldout, |list| list.flex_1().min_h_0().scroll_y())
                    .when(!foldout, |list| list.border_b_1()),
            )
            .when(
                overlay == Overlay::Branches && self.inspection().is_some(),
                |panel| {
                    let can_merge = self.inspection().is_some_and(|inspection| {
                        inspection.operation.is_none()
                            && inspection.status.branch.is_some()
                            && inspection.status.head.is_some()
                    });
                    let branch = self
                        .inspection()
                        .and_then(|inspection| inspection.status.branch.clone())
                        .unwrap_or_else(|| "the current branch".to_owned());
                    panel.child(
                        footer("picker-branch-footer").flex_col().child(
                            crate::controls::plain_button_frame(
                                "picker-merge-branch",
                                "Merge into current branch…",
                                can_merge,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.open_merge_picker(window, cx)
                                }),
                            )
                            .justify_center()
                            .gap_2()
                            .when(can_merge, |el| el.hover(|s| s.bg(colors.secondary_hover)))
                            .child(octicon(Octicon::GIT_MERGE, colors.muted))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(crate::controls::strong_tail(
                                        format!("Choose a branch to merge into {branch}"),
                                        branch.len(),
                                    )),
                            ),
                        ),
                    )
                },
            )
            .into_any_element()
    }

    /// Changes a preference and applies its side effects, as every Preferences control does.
    /// While Options is open this previews the change; its Save button stores it.
    pub(super) fn set_preference(
        &mut self,
        key: Key,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(key, Key::Editor | Key::Shell) {
            self.choose_tool(key, value, window, cx);
        } else {
            self.settings.set(key, value);
        }
        self.update_kit_theme(window, cx);
        if key == Key::Spellcheck {
            self.configure_spelling(cx);
        }
        self.queue_save(window, cx);
        cx.notify();
    }

    fn preferences(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        use crate::controls::{checkbox, field, radio};
        // Desktop's vertical tab bar, with its icons.
        let section_tabs = Section::ALL
            .into_iter()
            .enumerate()
            .map(|(index, section)| {
                let label = section.label();
                let icon = match section {
                    Section::Accounts => Octicon::HOME,
                    Section::Integrations => Octicon::PERSON,
                    Section::Copilot => Octicon::COPILOT,
                    Section::Git => Octicon::GIT_COMMIT,
                    Section::Appearance => Octicon::PAINTBRUSH,
                    Section::Notifications => Octicon::BELL,
                    Section::Prompts => Octicon::QUESTION,
                    Section::Advanced => Octicon::GEAR,
                    Section::Accessibility => Octicon::ACCESSIBILITY,
                };
                let selected = self.section == section;
                let tab = crate::controls::plain_button_frame(
                    ("section", index),
                    label,
                    true,
                    colors,
                    cx.listener(move |this, _, _, cx| {
                        this.section = section;
                        cx.notify();
                    }),
                );
                crate::controls::vertical_tab(tab, selected, icon, label, colors)
            });
        let muted = |message: &'static str| {
            div()
                .type_small()
                .text_color(colors.muted)
                .child(gpui::Text::new_inaccessible(message.into()))
        };
        let settings = Key::ALL
            .into_iter()
            .filter(|key| {
                let setting = key.setting();
                setting.section == self.section
                    && setting.visible_on(cfg!(target_os = "macos"))
                    && setting.section != Section::Integrations
            })
            .map(|key| (key, {
                let setting = key.setting();
                let value = self.settings.value(key);
                let available = setting.available(self.services.capabilities)
                    && !matches!(value, Value::Text(_));
                let set = move |next: Value| {
                    cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, window, cx| {
                        this.set_preference(key, next.clone(), window, cx)
                    })
                };
                let id = |suffix: &str| {
                    ElementId::Name(format!("pref-{key:?}{suffix}").into())
                };
                match value {
                    Value::Toggle(on) => div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(checkbox(
                            id(""),
                            setting.label,
                            if on { Toggled::True } else { Toggled::False },
                            available,
                            colors,
                            set(Value::Toggle(!on)),
                        ))
                        .child(
                            div()
                                .text_color(if available { colors.text } else { colors.muted })
                                .child(gpui::Text::new_inaccessible(setting.label.into())),
                        )
                        .when(!available, |row| row.child(muted("Unavailable")))
                        .into_any_element(),
                    Value::Theme(current) => div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .w_full()
                        .child(preference_group_heading("theme-heading", setting.label))
                        .child(
                            div()
                                .id(id("-options"))
                                .role(Role::RadioGroup)
                                .aria_label(setting.label)
                                .w_full()
                                .flex()
                                .gap(px(10.))
                                .children(
                                    // Desktop's order, then the port's high-contrast theme.
                                    [
                                        (Theme::Light, "Light"),
                                        (Theme::Dark, "Dark"),
                                        (Theme::System, "System"),
                                        (Theme::HighContrast, "High contrast"),
                                    ]
                                    .map(|(theme, label)| {
                                        crate::controls::theme_card(
                                            id(&format!("-{theme:?}")),
                                            label,
                                            theme_picture(theme),
                                            current == theme,
                                            available,
                                            colors,
                                            set(Value::Theme(theme)),
                                        )
                                        .aria_label(format!("{}: {label}", setting.label))
                                        .flex_1()
                                        .min_w_0()
                                    }),
                                ),
                        )
                        .into_any_element(),
                    // Desktop's Appearance tab picks these from Selects.
                    Value::TabSize(_) => self.preference_select(
                        key,
                        setting.label,
                        &value,
                        desktop_core::TAB_SIZES
                            .map(|size| {
                                let text = if Value::TabSize(size) == setting.default {
                                    format!("{size} (default)")
                                } else {
                                    size.to_string()
                                };
                                (Value::TabSize(size), text)
                            })
                            .to_vec(),
                        available,
                        colors,
                        cx,
                    ),
                    Value::Date(_) => self.preference_select(
                        key,
                        setting.label,
                        &value,
                        desktop_core::DateFormat::ALL
                            .map(|format| (Value::Date(format), crate::time::example_date(format)))
                            .to_vec(),
                        available,
                        colors,
                        cx,
                    ),
                    Value::Time(_) => self.preference_select(
                        key,
                        setting.label,
                        &value,
                        desktop_core::TimeFormat::ALL
                            .map(|format| (Value::Time(format), crate::time::example_time(format)))
                            .to_vec(),
                        available,
                        colors,
                        cx,
                    ),
                    Value::Number(_) => self.preference_select(
                        key,
                        setting.label,
                        &value,
                        desktop_core::NumberFormat::ALL
                            .map(|format| (Value::Number(format), format.example()))
                            .to_vec(),
                        available,
                        colors,
                        cx,
                    ),
                    Value::Strategy(current) => div()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(preference_group_heading("switch-branch-heading", setting.label))
                        .child(
                            div()
                                .id(id("-options"))
                                .role(Role::RadioGroup)
                                .aria_label(setting.label)
                                .flex()
                                .flex_col()
                                .gap_1()
                                .children(
                                    [
                                        (
                                            UncommittedStrategy::Ask,
                                            "Ask me where I want the changes to go",
                                        ),
                                        (
                                            UncommittedStrategy::Move,
                                            "Always bring my changes to my new branch",
                                        ),
                                        (
                                            UncommittedStrategy::Stash,
                                            "Always stash and leave my changes on the current branch",
                                        ),
                                    ]
                                    .map(|(strategy, label)| {
                                        radio(
                                            id(&format!("-{strategy:?}")),
                                            label,
                                            current == strategy,
                                            available,
                                            colors,
                                            set(Value::Strategy(strategy)),
                                        )
                                    }),
                                ),
                        )
                        .into_any_element(),
                    Value::Text(_) => field(setting.label, colors)
                        .child(muted("Unavailable on this system."))
                        .into_any_element(),
                }
            }))
            .collect::<Vec<_>>();
        // Desktop heads Appearance's groups with h2s ("Formatting", "Miscellaneous") and puts
        // the date and time formats side by side.
        let mut grouped = Vec::with_capacity(settings.len());
        let mut pending_date = None;
        for (key, element) in settings {
            match key {
                Key::DateFormat => {
                    grouped.push(preference_group_heading("formatting-heading", "Formatting"));
                    pending_date = Some(element);
                    continue;
                }
                Key::TimeFormat => {
                    if let Some(date) = pending_date.take() {
                        grouped.push(
                            div()
                                .flex()
                                .gap_4()
                                .child(div().flex_1().min_w_0().child(date))
                                .child(div().flex_1().min_w_0().child(element))
                                .into_any_element(),
                        );
                        continue;
                    }
                }
                Key::TabSize => grouped.push(preference_group_heading(
                    "miscellaneous-heading",
                    "Miscellaneous",
                )),
                Key::CommitLength => grouped.push(preference_group_heading(
                    "commit-length-heading",
                    "Commit Length",
                )),
                _ => {}
            }
            grouped.extend(pending_date.take());
            grouped.push(element);
        }
        grouped.extend(pending_date);
        let settings = grouped;
        let heading = |label: &'static str| {
            div()
                .id("preference-heading")
                .role(Role::Heading)
                .aria_level(2)
                .type_title()
                .child(text!(label))
        };
        let content = div()
            .id("preference-content")
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(heading(self.section.label()))
                    .child(crate::controls::link_button(
                        "reset-section",
                        "Reset this section",
                        true,
                        colors,
                        cx.listener(|this, _, window, cx| {
                            this.settings.reset(this.section);
                            this.update_kit_theme(window, cx);
                            if this.section == Section::Advanced {
                                this.configure_spelling(cx);
                            }
                            if this.section == Section::Integrations {
                                this.load_integrations(window, cx);
                            }
                            this.queue_save(window, cx);
                            cx.notify();
                        }),
                    )),
            )
            .when(self.section == Section::Copilot, |panel| {
                panel.child(self.copilot_settings_actions(colors, cx))
            })
            .when(self.section == Section::Accounts, |panel| {
                panel.child(self.accounts_preferences(colors, cx))
            })
            .when(self.section == Section::Git, |panel| {
                panel.child(self.git_preferences(colors, cx))
            })
            .when(self.section == Section::Notifications, |panel| {
                panel.child(muted(
                    "Desktop Native shows a notification when checks on a pull request for the current branch finish. It follows the operating system's notification settings.",
                ))
            })
            .when(self.section == Section::Prompts, |panel| {
                panel.child(preference_group_heading(
                    "show-confirm-dialog-heading",
                    "Show a confirmation dialog before...",
                ))
            })
            .children(settings)
            .when(self.section == Section::Copilot, |panel| {
                let account = self.copilot_conflict_account();
                let enabled = match account {
                    Some(account) => self.settings.always_use_copilot_for_conflicts(account),
                    None => self.settings.copilot_conflict_account.is_some(),
                };
                let account_label = account
                    .or(self.settings.copilot_conflict_account.as_deref())
                    .unwrap_or("Copilot is unavailable.");
                panel
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                checkbox(
                                    "pref-always-use-copilot-conflicts",
                                    "Always use Copilot for conflict suggestions",
                                    if enabled { Toggled::True } else { Toggled::False },
                                    account.is_some() || enabled,
                                    colors,
                                    cx.listener(move |this, _, window, cx| {
                                        this.settings.copilot_conflict_account = if enabled {
                                            None
                                        } else {
                                            this.copilot_conflict_account().map(str::to_owned)
                                        };
                                        this.queue_save(window, cx);
                                        cx.notify();
                                    }),
                                )
                                .mt(px(1.)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(gpui::Text::new_inaccessible(
                                        "Always use Copilot for conflict suggestions".into(),
                                    ))
                                    .child(
                                        div()
                                            .text_color(colors.muted)
                                            .child(text!(account_label.to_owned())),
                                    )
                                    .child(
                                        div().text_color(colors.muted).child(text!(
                                            "Automatically send supported unresolved blocks from the active repository to this account. For modify/delete conflicts, send the remaining side. Review and choose which suggestions to apply."
                                        )),
                                    ),
                            ),
                    )
                    .child(self.copilot_settings_view(colors, cx))
            })
            .when(self.section == Section::Integrations, |panel| {
                panel.child(self.integrations_view(colors, cx))
            });
        div()
            .flex()
            .gap_4()
            .min_h(px(440.))
            .child(
                div()
                    .id("preference-sections")
                    .role(Role::TabList)
                    .aria_label("Preference sections")
                    .flex_none()
                    .w(px(150.))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(section_tabs),
            )
            .child(content)
            .into_any_element()
    }
}

impl Shell {
    pub(super) fn repository_tabs(
        &self,
        enabled: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("views")
            .role(Role::TabList)
            .aria_label("Repository views")
            .flex()
            .border_b_1()
            .border_color(colors.border)
            .children(
                [
                    ("changes", "Changes", Tab::Changes, Command::Changes),
                    ("history", "History", Tab::History, Command::History),
                    ("graph", "Graph", Tab::Graph, Command::Graph),
                ]
                .into_iter()
                .enumerate()
                .flat_map(|(index, (id, label, tab, command))| {
                    let selected = self.tab == tab;
                    // Desktop's line between two tabs, down to the tab bar's border.
                    let separator = (index > 0).then(|| {
                        div()
                            .w(px(1.))
                            .flex_none()
                            .bg(colors.border)
                            .into_any_element()
                    });
                    // Desktop's counter after "Changes": the number of changed files.
                    let count = (tab == Tab::Changes)
                        .then(|| {
                            self.inspection()
                                .map(|inspection| inspection.status.changes.len())
                        })
                        .flatten()
                        .filter(|count| *count > 0);
                    let tab = crate::controls::plain_button_frame(
                        id,
                        label,
                        enabled,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.run(command, window, cx);
                        }),
                    )
                    .gap(px(4.))
                    .child(gpui::Text::new_inaccessible(label.into()))
                    .when_some(count, |tab, count| {
                        tab.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(2.))
                                .rounded_full()
                                .bg(colors.selected)
                                .type_micro()
                                .line_height(gpui::relative(1.))
                                .child(gpui::Text::new_inaccessible(count.to_string().into())),
                        )
                    })
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    // The tab bar's own border completes `--tab-bar-height`.
                    .min_h_0()
                    .h(px(metrics::TAB_BAR_HEIGHT - 1.))
                    .rounded_none()
                    .border_0()
                    .border_b(px(3.))
                    .border_color(if selected {
                        colors.tab_active
                    } else {
                        gpui::transparent_black()
                    })
                    .bg(colors.background)
                    // As Desktop, only focus from the keyboard shows.
                    .focus(|s| s)
                    .focus_visible(|s| s.bg(colors.accent.opacity(0.15)))
                    .hover(|s| s.bg(colors.hover))
                    .into_any_element();
                    separator.into_iter().chain([tab])
                }),
            )
    }

    /// Desktop's repository list context menu. Copying and revealing work for any row; the
    /// commands that act on the open repository are enabled on its own row.
    #[allow(clippy::too_many_arguments)]
    fn repository_row_menu(
        &self,
        id: RepositoryId,
        name: String,
        path: std::path::PathBuf,
        active: bool,
        at: gpui::Point<gpui::Pixels>,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let item =
            |item_id: (&'static str, usize), label: &str, enabled: bool, action: ShellAction| {
                crate::controls::menu_item(
                    item_id,
                    label,
                    enabled,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.dialog.repository_menu = None;
                        action(this, window, cx);
                        cx.notify();
                    }),
                )
            };
        let index = id.0 as usize;
        let shown_path = {
            let text = path.to_string_lossy();
            text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
        };
        let reveal = path.clone();
        let editor = self.editor().is_some();
        let menu = div()
            .id(("repository-menu", index))
            .track_focus(&self.pointer_menu_focus)
            .role(Role::Menu)
            .aria_label(format!("Actions for {name}"))
            .occlude()
            .w(px(250.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.dialog.repository_menu = None;
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.dialog.repository_menu = None;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(item(
                ("repository-alias", index),
                "Change alias…",
                active,
                Box::new(|this, window, cx| this.run(Command::RenameRepository, window, cx)),
            ))
            .child(menu_separator(colors))
            .child(item(
                ("copy-repository-name", index),
                "Copy repo name",
                true,
                Box::new(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(name.clone()))
                }),
            ))
            .child(item(
                ("copy-repository-path", index),
                "Copy repo path",
                true,
                Box::new(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(shown_path.clone()))
                }),
            ))
            .child(menu_separator(colors))
            .child(item(
                ("repository-github", index),
                "View on GitHub",
                active && self.github_page_available(),
                Box::new(|this, window, cx| {
                    this.dismiss(window, cx);
                    this.view_on_github(cx)
                }),
            ))
            .when(self.terminal_available(), |menu| {
                menu.child(item(
                    ("repository-terminal", index),
                    &self.terminal_label(),
                    active,
                    Box::new(|this, window, cx| {
                        this.dismiss(window, cx);
                        this.open_in_terminal(window, cx)
                    }),
                ))
            })
            .child(item(
                ("repository-explorer", index),
                if cfg!(windows) {
                    "Show in Explorer"
                } else if cfg!(target_os = "macos") {
                    "Show in Finder"
                } else {
                    "Show in your File Manager"
                },
                true,
                Box::new(move |_, _, cx| cx.reveal_path(&reveal)),
            ))
            .child(item(
                ("repository-editor", index),
                &self.editor_label(),
                active && editor,
                Box::new(|this, window, cx| {
                    this.dismiss(window, cx);
                    this.open_in_editor(window, cx)
                }),
            ))
            .child(menu_separator(colors))
            .child(
                item(
                    ("repository-remove", index),
                    "Remove…",
                    active,
                    Box::new(|this, window, cx| this.open(Overlay::ForgetLocal, window, cx)),
                )
                .text_color(colors.alert),
            );
        gpui::deferred(
            gpui::anchored()
                .position(at)
                .snap_to_window_with_margin(px(8.))
                .child(menu),
        )
        .with_priority(1)
    }

    /// Turns a local branch row into Desktop's in-place rename field.
    fn start_branch_rename(
        &mut self,
        reference: desktop_core::Reference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = reference
            .name
            .strip_prefix("refs/heads/")
            .map(str::to_owned)
        else {
            return;
        };
        let field = cx.new(|cx| InputState::new(window, cx).default_value(current));
        field.update(cx, |field, cx| field.focus(window, cx));
        let target = reference.clone();
        let subscription = cx.subscribe_in(
            &field,
            window,
            move |this, field, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let name = field.read(cx).value().trim().to_owned();
                    let previous = target.name.trim_start_matches("refs/heads/").to_owned();
                    this.dialog.branch_rename = None;
                    if !name.is_empty() && name != previous {
                        this.confirm_local(
                            LocalAction::RenameBranch {
                                branch: target.clone(),
                                name: name.clone(),
                            },
                            format!("Rename {previous} to {name}."),
                            window,
                            cx,
                        );
                    }
                    cx.notify();
                }
            },
        );
        self.dialog.branch_rename = Some((reference, field, subscription));
        cx.notify();
    }

    /// Whether the branch foldout offers Desktop's Pull requests tab: not for a repository
    /// known to have no remote on GitHub. Until its remotes are read, the tab stays.
    pub(super) fn pull_requests_available(&self) -> bool {
        self.services.github.is_some()
            && self.inspection().is_some()
            && self.active_remote_facts().is_none_or(|facts| facts.github)
    }

    /// Desktop's `Select` for a stored preference: the current choice in a box, and the
    /// choices in a list under it while open.
    #[allow(clippy::too_many_arguments)]
    fn preference_select(
        &self,
        key: Key,
        label: &'static str,
        current: &Value,
        choices: Vec<(Value, String)>,
        available: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        crate::controls::field(label, colors)
            .child(self.preference_select_box(key, label, current, choices, available, colors, cx))
            .into_any_element()
    }

    /// [`Self::preference_select`] without its visible label.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn preference_select_box(
        &self,
        key: Key,
        label: &'static str,
        current: &Value,
        choices: Vec<(Value, String)>,
        available: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let open = self.open_select == Some(key);
        let shell = cx.weak_entity();
        let toggle: crate::controls::SelectToggle = std::rc::Rc::new(move |_, cx| {
            shell
                .update(cx, |this, cx| {
                    this.open_select = (this.open_select != Some(key)).then_some(key);
                    cx.notify();
                })
                .ok();
        });
        let shown = choices
            .iter()
            .find(|(value, _)| value == current)
            .map(|(_, text)| text.clone())
            .unwrap_or_default();
        let options = choices
            .into_iter()
            .enumerate()
            .map(|(index, (value, text))| {
                let selected = &value == current;
                crate::controls::plain_button_frame(
                    ElementId::Name(format!("pref-{key:?}-{index}").into()),
                    format!("{label}: {text}"),
                    available,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        this.open_select = None;
                        this.set_preference(key, value.clone(), window, cx)
                    }),
                )
                .role(Role::ListBoxOption)
                .aria_selected(selected)
                .w_full()
                .min_h(px(24.))
                .px_2()
                .border_0()
                .rounded_none()
                .hover(|s| s.bg(colors.hover))
                .child(div().w(px(16.)).flex_none().when(selected, |mark| {
                    mark.child(octicon(Octicon::CHECK, colors.text))
                }))
                .child(gpui::Text::new_inaccessible(text.into()))
                .into_any_element()
            })
            .collect::<Vec<_>>();
        div()
            .relative()
            .flex()
            .child(
                crate::controls::select_box(
                    ElementId::Name(format!("pref-{key:?}-select").into()),
                    label,
                    shown,
                    open,
                    available,
                    colors,
                    toggle,
                )
                .flex_1(),
            )
            .when(open, |select| {
                select.child(crate::controls::select_options(colors, options))
            })
    }

    /// The date and time patterns for absolute dates, when Appearance prefers them.
    pub(super) fn date_style(&self) -> Option<crate::time::DateStyle> {
        if self.settings.value(Key::AbsoluteDates) != Value::Toggle(true) {
            return None;
        }
        let Value::Date(date) = self.settings.value(Key::DateFormat) else {
            return None;
        };
        let Value::Time(time) = self.settings.value(Key::TimeFormat) else {
            return None;
        };
        Some((date, time))
    }

    /// A count written in Appearance's number format, as Desktop's `formatNumber` does.
    pub(super) fn format_count(&self, value: usize) -> String {
        match self.settings.value(Key::NumberFormat) {
            Value::Number(format) => format.count(value as u64),
            _ => value.to_string(),
        }
    }

    /// Desktop's Add button beside the repository filter: a caret button whose menu clones,
    /// creates or adds a repository.
    fn add_repository_button(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let enabled = self.activity().interactive();
        let open = self.dialog.add_repository_menu;
        let toggle = |open: bool| {
            move |this: &mut Self, cx: &mut Context<Self>| {
                if this.dialog.add_repository_menu != open {
                    this.dialog.add_repository_menu = open;
                    cx.notify();
                }
            }
        };
        let item = |id: &'static str, label: &'static str, action: ShellAction| {
            crate::controls::menu_item(
                id,
                label,
                enabled,
                colors,
                cx.listener(move |this, _, window, cx| {
                    this.dialog.add_repository_menu = false;
                    action(this, window, cx);
                    cx.notify();
                }),
            )
        };
        let mut clone_item = None;
        if cfg!(windows) {
            clone_item = Some(item(
                "picker-clone-repository",
                "Clone repository…",
                Box::new(|this, window, cx| this.open_clone_local(window, cx)),
            ));
        }
        let menu = div()
            .id("add-repository-menu")
            .role(Role::Menu)
            .aria_label("Add")
            .occlude()
            .w(px(220.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                this.dialog.add_repository_menu = false;
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.dialog.add_repository_menu = false;
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .children(clone_item)
            .child(item(
                "picker-create-repository",
                "Create new repository…",
                Box::new(|this, window, cx| this.open_create_local(window, cx)),
            ))
            .child(item(
                "picker-open-folder",
                "Add existing repository…",
                Box::new(|this, window, cx| {
                    this.dismiss(window, cx);
                    this.run(Command::Browse, window, cx);
                }),
            ));
        let expand = toggle(true);
        let collapse = toggle(false);
        let shell = cx.weak_entity();
        let shell_collapse = cx.weak_entity();
        div()
            .relative()
            .flex_none()
            .child(
                crate::controls::plain_button_frame(
                    "add-repository",
                    "Add",
                    enabled,
                    colors,
                    cx.listener(|this, _, _, cx| {
                        this.dialog.add_repository_menu = !this.dialog.add_repository_menu;
                        cx.notify();
                    }),
                )
                .aria_expanded(open)
                .on_a11y_action(gpui::accesskit::Action::Expand, move |_, _, cx| {
                    shell.update(cx, |this, cx| expand(this, cx)).ok();
                })
                .on_a11y_action(gpui::accesskit::Action::Collapse, move |_, _, cx| {
                    shell_collapse
                        .update(cx, |this, cx| collapse(this, cx))
                        .ok();
                })
                .flex()
                .items_center()
                .gap_1()
                .h(px(crate::controls::metrics::CONTROL_HEIGHT))
                .px(px(10.))
                .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                .border_1()
                .border_color(colors.border_strong)
                .bg(colors.surface)
                .when(enabled, |button| button.hover(|s| s.bg(colors.hover)))
                .child(gpui::Text::new_inaccessible("Add".into()))
                .child(octicon(Octicon::TRIANGLE_DOWN, colors.text).size(px(12.))),
            )
            // The menu hangs from the button's bottom-right corner, as Desktop's does.
            .when(open, |anchor| {
                anchor.child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px(crate::controls::metrics::CONTROL_HEIGHT + 2.))
                        .child(
                            gpui::deferred(
                                gpui::anchored()
                                    .anchor(gpui::Anchor::TopRight)
                                    .snap_to_window_with_margin(px(8.))
                                    .child(menu),
                            )
                            .with_priority(1),
                        ),
                )
            })
            .into_any_element()
    }

    /// Once the notice changed, the same text again is news to the open dialog.
    pub(super) fn follow_notice(&mut self) {
        if self.earlier_notice != self.notice {
            self.earlier_notice = None;
        }
    }

    /// The notice a dialog shows: one raised since it opened, unless it has its own place
    /// for them.
    pub(super) fn dialog_notice(&self, overlay: Overlay) -> Option<SharedString> {
        self.notice.clone().filter(|notice| {
            self.earlier_notice.as_ref() != Some(notice)
                && !matches!(
                    overlay,
                    Overlay::CloneLocal | Overlay::Error | Overlay::CommitIdentity
                )
        })
    }

    pub(super) fn active_remote_facts(&self) -> Option<RemoteFacts> {
        self.active
            .and_then(|id| self.remote_facts.get(&id))
            .copied()
    }

    /// Desktop's Branches / Pull requests tabs at the top of the branch foldout.
    pub(super) fn foldout_tabs(
        &self,
        pull_requests: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let enabled = self.activity().accepts_writes();
        div()
            .id("branch-foldout-tabs")
            .role(Role::TabList)
            .aria_label("Branches and pull requests")
            .flex_none()
            .flex()
            .border_b_1()
            .border_color(colors.border)
            .children(
                [
                    ("branches-tab", "Branches", false),
                    ("pull-requests", "Pull requests", true),
                ]
                .map(|(id, label, prs)| {
                    let selected = prs == pull_requests;
                    crate::controls::plain_button_frame(
                        id,
                        label,
                        enabled,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            if prs {
                                if this.overlay != Some(Overlay::PullRequests) {
                                    this.open_pull_requests(window, cx);
                                }
                            } else if this.overlay != Some(Overlay::Branches) {
                                this.open(Overlay::Branches, window, cx);
                            }
                        }),
                    )
                    .child(gpui::Text::new_inaccessible(label.into()))
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .flex_1()
                    .flex()
                    .justify_center()
                    .items_center()
                    .h(px(metrics::TAB_BAR_HEIGHT))
                    .rounded_none()
                    .border_0()
                    .border_b_2()
                    .border_color(if selected {
                        colors.tab_active
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |tab| tab.type_strong())
                    .hover(|s| s.bg(colors.hover))
                }),
            )
    }

    pub(super) fn sidebar_splitter(
        &self,
        enabled: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("splitter")
            .role(Role::Slider)
            .aria_label("Sidebar width")
            .aria_description("Use Left and Right to resize the sidebar.")
            .aria_orientation(gpui::Orientation::Horizontal)
            .aria_numeric_value(self.settings.sidebar as f64)
            .aria_min_numeric_value(f64::from(desktop_core::SIDEBAR_MIN))
            .aria_max_numeric_value(sidebar_width(i32::MAX, rect(window.bounds()).width) as f64)
            .key_context("DesktopSidebarSplitter")
            // Desktop's 5px resize handle lies over the sidebar's 1px right border.
            .w(px(5.))
            .ml(px(-5.))
            .flex_none()
            .cursor_col_resize()
            .when(enabled, |splitter| {
                splitter
                    // Desktop's handle shows nothing and Tab passes it by. Left and Right work
                    // once it is clicked.
                    .track_focus(&self.splitter_focus)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            this.dragging = true;
                            window.focus(&this.splitter_focus, cx);
                            // The handle lies over the list, whose row would start a drag too.
                            cx.stop_propagation();
                        }),
                    )
                    .on_action(cx.listener(|this, _: &GrowSidebar, window, cx| {
                        this.run(Command::MoreWidth, window, cx);
                        this.queue_save(window, cx);
                    }))
                    .on_action(cx.listener(|this, _: &ShrinkSidebar, window, cx| {
                        this.run(Command::LessWidth, window, cx);
                        this.queue_save(window, cx);
                    }))
            })
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.request_commit_author(window, cx);
        let colors = Palette::new(
            self.is_dark(window),
            self.settings.theme() == Theme::HighContrast,
        );
        self.follow_notice();
        // History reads the window's state in what follows and renders as its own entity.
        self.push_history_context(colors, cx);
        self.push_graph_context(colors, cx);
        self.push_commit_context(colors, window, cx);
        self.request_history_avatars(window, cx);
        self.select_default_rows(window, cx);
        if self.overlay.is_none() {
            self.edit_focus = window.focused(cx);
        }
        // The diff renders as its own entity after this frame's tree: give it this frame's
        // state first.
        self.push_diff_context(colors, cx);
        let label = self
            .active
            .and_then(|id| self.registration(id))
            .map(registration_label);
        let branch = self.current_branch_label();
        let repository = label.as_deref().unwrap_or("Choose repository");
        let has_overlay = self.overlay.is_some();
        div()
            .id("desktop-shell")
            .key_context("DesktopNative")
            .track_focus(&self.root_focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(colors.background)
            .text_color(colors.text)
            .type_body()
            .line_height(gpui::relative(crate::typography::LINE_HEIGHT))
            .on_action(cx.listener(|_, _: &NextFocus, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousFocus, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &CancelOverlay, window, cx| {
                if this.dialog.expanded_reference.is_some() {
                    // Escape closes an open branch context menu before its picker.
                    this.dialog.expanded_reference = None;
                    cx.notify();
                } else if this.dialog.repository_menu.is_some() {
                    this.dialog.repository_menu = None;
                    cx.notify();
                } else if this.diff.update(cx, |diff, cx| diff.dismiss_popup(cx))
                    || this.graph.update(cx, |graph, cx| graph.dismiss_popup(cx))
                {
                } else if this.open_select.is_some() {
                    this.open_select = None;
                    cx.notify();
                } else if this.overlay.is_some() && !this.quitting {
                    this.policy.resolve(false);
                    this.dismiss(window, cx);
                } else {
                    this.close_diff_find(window, cx);
                }
            }))
            .on_action(
                cx.listener(|this, _: &OpenMenu, window, cx| {
                    this.run(Command::OpenMenu, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenFileMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::File, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenEditMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::Edit, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenViewMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::View, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenRepositoryMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::Repository, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenBranchMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::Branch, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenHelpMenu, window, cx| {
                this.open_menu_section(app_menu::MenuSection::Help, window, cx)
            }))
            .on_action(cx.listener(|this, _: &OpenRepositories, window, cx| {
                this.run(Command::Repositories, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &OpenFolder, window, cx| {
                    this.run(Command::Browse, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &OpenPreferences, window, cx| {
                this.run(Command::Preferences, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Refresh, window, cx| this.run(Command::Refresh, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowChanges, window, cx| {
                this.run(Command::Changes, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowHistory, window, cx| {
                this.run(Command::History, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &ShowGraph, window, cx| this.run(Command::Graph, window, cx)),
            )
            .on_action(cx.listener(|this, _: &FindDiff, window, cx| {
                this.show_diff_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &SubmitDraft, window, cx| {
                this.run(Command::Submit, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &Quit, window, cx| this.run(Command::Quit, window, cx)),
            )
            .on_action(cx.listener(|this, _: &ShowBranches, window, cx| {
                this.run(Command::Branches, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewRepository, window, cx| {
                this.shortcut_new_repository(window, cx)
            }))
            .on_action(cx.listener(|this, _: &CloneRepository, window, cx| {
                this.shortcut_clone_repository(window, cx)
            }))
            .on_action(cx.listener(|this, _: &Push, window, cx| {
                this.shortcut_sync(desktop_core::SyncKind::Push, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Pull, window, cx| {
                this.shortcut_sync(desktop_core::SyncKind::Pull, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Fetch, window, cx| {
                this.shortcut_sync(desktop_core::SyncKind::Fetch, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ShowInFileManager, window, cx| {
                this.show_in_file_manager(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &OpenInEditor, window, cx| this.open_in_editor(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &OpenInTerminal, window, cx| {
                    this.open_in_terminal(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ViewOnGitHub, _, cx| this.view_on_github(cx)))
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, cx| {
                    if this.dragging {
                        this.resize(f32::from(event.position.x).round() as i32, window, cx);
                    }
                    let x = f32::from(event.position.x);
                    let commit_view = this.commit_view().clone();
                    commit_view.update(cx, |history, cx| history.drag_files(x, cx));
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.dragging {
                        this.dragging = false;
                        this.queue_save(window, cx);
                    }
                    let commit_view = this.commit_view().clone();
                    commit_view.update(cx, |history, _| history.end_files_drag());
                    this.end_line_drag(cx);
                }),
            )
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    if this.overlay.is_none() && this.command_enabled(Command::Browse) {
                        if let [path] = paths.0.as_slice() {
                            this.open_folder(RepositoryFolder::Dropped(path.clone()), window, cx);
                        } else {
                            this.report_open_error("Drop one Git folder at a time.".into(), cx);
                        }
                    }
                }),
            )
            .when(super::title_bar::TITLE_BAR, |shell| {
                shell.child(self.title_bar(colors, window, cx))
            })
            .child(
                div()
                    .id("toolbar")
                    .role(Role::Toolbar)
                    .aria_label("Repository toolbar")
                    .flex()
                    .items_center()
                    .flex_none()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(TOOLBAR_HEIGHT))
                    // Desktop's welcome flow fills the window without the toolbar. After
                    // `flex()`, which would show it again.
                    .when(self.settings.onboarding != Onboarding::Ready, |bar| {
                        bar.hidden()
                    })
                    .gap(px(TOOLBAR_GAP))
                    .px(px(TOOLBAR_PADDING))
                    .bg(colors.toolbar)
                    .text_color(colors.toolbar_text)
                    .border_b_1()
                    .border_color(colors.toolbar_border)
                    .when(!super::title_bar::TITLE_BAR, |toolbar| {
                        toolbar.child({
                            let enabled = !has_overlay && self.command_enabled(Command::OpenMenu);
                            let expanded = self.overlay == Some(Overlay::Menu);
                            crate::controls::plain_button_frame(
                                "application-menu",
                                "Menu",
                                enabled,
                                colors,
                                cx.listener(|this, _, window, cx| {
                                    this.run(Command::OpenMenu, window, cx)
                                }),
                            )
                            .tooltip(|window, cx| {
                                crate::controls::tooltip("Menu (Alt+A)", window, cx)
                            })
                            .w(px(MENU_WIDTH))
                            .h_full()
                            .flex_none()
                            .justify_center()
                            .rounded_none()
                            .border_0()
                            .border_r_1()
                            .border_color(colors.toolbar_border)
                            .bg(if expanded {
                                colors.toolbar_active
                            } else {
                                colors.toolbar
                            })
                            .when(enabled && !expanded, |el| {
                                el.hover(|s| s.bg(colors.toolbar_hover))
                            })
                            .child(octicon(
                                Octicon::THREE_BARS,
                                if expanded {
                                    colors.toolbar_active_text
                                } else {
                                    colors.toolbar_text
                                },
                            ))
                        })
                    })
                    .children(
                        [
                            (
                                "current-repository",
                                Octicon::REPO,
                                "Current repository",
                                repository,
                                label.as_deref().unwrap_or("Current repository"),
                                Command::Repositories,
                                Overlay::Repositories,
                                self.settings.sidebar as f32,
                            ),
                            (
                                "current-branch",
                                Octicon::GIT_BRANCH,
                                "Current branch",
                                branch.as_str(),
                                branch.as_str(),
                                Command::Branches,
                                Overlay::Branches,
                                BRANCH_WIDTH,
                            ),
                        ]
                        .map(
                            |(id, icon, title, value, label, command, overlay, width)| {
                                let expanded = self.overlay == Some(overlay);
                                // Desktop names the branch being checked out.
                                let switching = match self.running_work() {
                                    Some(RunningWork::SwitchingTo(branch))
                                        if overlay == Overlay::Branches =>
                                    {
                                        Some(branch.as_str())
                                    }
                                    _ => None,
                                };
                                let (title, value, label) = switching
                                    .map_or((title, value, label), |branch| {
                                        ("Switching to branch", branch, branch)
                                    });
                                toolbar_button(
                                    id,
                                    icon,
                                    title,
                                    value,
                                    !has_overlay && self.command_enabled(command),
                                    expanded,
                                    switching.map(|_| 0.),
                                    colors,
                                    cx.listener(move |this, _, window, cx| {
                                        this.run(command, window, cx)
                                    }),
                                )
                                .aria_label(label.to_owned())
                                .aria_description(title)
                                .w(px(width))
                                // Desktop keeps the sidebar section's width; the branch
                                // button gives way, clipping its text and arrow down to
                                // its icon in narrow windows.
                                .when(overlay == Overlay::Repositories, |button| {
                                    button.flex_none()
                                })
                                .when(overlay != Overlay::Repositories, |button| {
                                    button.flex_shrink(1.).min_w(px(TOOLBAR_ICON_ONLY))
                                })
                                .child(octicon(
                                    if expanded {
                                        Octicon::TRIANGLE_UP
                                    } else {
                                        Octicon::TRIANGLE_DOWN
                                    },
                                    if expanded {
                                        colors.toolbar_active_text
                                    } else {
                                        colors.toolbar_text
                                    },
                                ))
                            },
                        ),
                    )
                    .when(self.inspection().is_some(), |toolbar| {
                        toolbar.child(self.sync_controls(!has_overlay, colors, cx))
                    }),
            )
            .children(self.check_notice_view(colors, cx))
            .children(self.push_recovery_view(colors, cx))
            .when(
                self.overlay.is_none()
                    && self
                        .settings
                        .github_tutorial
                        .as_ref()
                        .is_some_and(|tutorial| {
                            Some(tutorial.worktree) == self.active
                                && !tutorial.paused
                                && tutorial.completed_pull.is_none()
                        }),
                |shell| {
                    shell.child(div().px_3().child(button(
                        "continue-github-tutorial",
                        "Continue GitHub tutorial",
                        self.activity().idle(),
                        colors,
                        cx.listener(|this, _, window, cx| this.open_tutorial(window, cx)),
                    )))
                },
            )
            .child(crate::controls::banner_transition(
                "notice-transition",
                self.shown_notice().cloned().map(|notice| {
                    let message = notice.clone();
                    let kind = crate::controls::AppBannerKind::of_notice(
                        &notice,
                        self.success_notice.as_ref() == Some(&notice),
                    );
                    let dismiss = (kind != crate::controls::AppBannerKind::Progress).then(|| {
                        Box::new(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })) as crate::controls::AppBannerDismiss
                    });
                    let banner =
                        crate::controls::app_banner("notice", kind, notice, colors, dismiss)
                            .when_some(self.assisted_apply_cancel.as_ref(), |row, token| {
                                row.child(button(
                                    "cancel-assisted-apply",
                                    "Cancel assisted commits",
                                    !token.is_cancelled(),
                                    colors,
                                    cx.listener(|shell, _, _, cx| {
                                        if let Some(token) = &shell.assisted_apply_cancel {
                                            token.cancel();
                                            shell.notice =
                                                Some("Cancelling assisted commits…".into());
                                            cx.notify();
                                        }
                                    }),
                                ))
                            })
                            .when_some(
                                self.clone_cancel
                                    .as_ref()
                                    .and_then(|token| token.transfer_progress()),
                                |row, progress| {
                                    row.child(
                                        crate::controls::progress_bar(
                                            "clone-progress",
                                            remotes::clone_percent(progress),
                                            colors,
                                        )
                                        .w(px(160.)),
                                    )
                                },
                            )
                            .when(
                                self.clone_cancel
                                    .as_ref()
                                    .is_some_and(|token| token.transfer_progress().is_none()),
                                |row| {
                                    row.child(
                                        crate::controls::indeterminate_progress_bar(
                                            "clone-progress",
                                            "Starting to clone",
                                            colors,
                                        )
                                        .w(px(160.)),
                                    )
                                },
                            )
                            .when_some(self.clone_cancel.as_ref(), |row, token| {
                                row.child(button(
                                    "cancel-clone",
                                    "Cancel clone",
                                    !token.is_cancelled(),
                                    colors,
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(token) = &this.clone_cancel {
                                            token.cancel();
                                            this.notice = Some("Cancelling clone…".into());
                                            cx.notify();
                                        }
                                    }),
                                ))
                            })
                            .when_some(
                                self.commit_publication
                                    .as_ref()
                                    .filter(|token| token.transfer_progress().is_some()),
                                |row, token| {
                                    row.child(button(
                                        "cancel-after-commit",
                                        "Cancel automatic push",
                                        !token.is_cancelled(),
                                        colors,
                                        cx.listener(|this, _, _, cx| {
                                            if let Some(token) = &this.commit_publication {
                                                token.cancel();
                                                this.notice =
                                                    Some("Cancelling automatic push…".into());
                                                cx.notify();
                                            }
                                        }),
                                    ))
                                },
                            );
                    (message, banner.into_any_element())
                }),
                colors,
            ))
            .child(crate::controls::banner_transition(
                "error-transition",
                self.error.clone().map(|error| {
                    let banner = crate::controls::app_banner(
                        "error-banner",
                        crate::controls::AppBannerKind::Error,
                        error.clone(),
                        colors,
                        Some(Box::new(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        }))),
                    );
                    (error, banner.into_any_element())
                }),
                colors,
            ))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .when(
                        self.settings.onboarding == Onboarding::Ready
                            && self.inspection().is_none()
                            // Desktop's get-started view fills the window.
                            && !matches!(self.session.state(), SessionState::Empty),
                        |el| {
                            el.child(
                                div()
                                    .id("sidebar")
                                    .w(px(self.settings.sidebar as f32))
                                    .flex_none()
                                    .border_r_1()
                                    .border_color(colors.border)
                                    .bg(colors.surface)
                                    .child(self.repository_tabs(
                                        !has_overlay && !self.quitting,
                                        colors,
                                        cx,
                                    )),
                            )
                            .child(self.sidebar_splitter(
                                !has_overlay,
                                window,
                                cx,
                            ))
                        },
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.content(colors, window, cx)),
                    ),
            )
            .child(self.dialog_backdrop(window))
            .when_some(self.overlay, |el, overlay| {
                el.child(self.overlay(overlay, colors, window, cx))
            })
    }
}

/// A branch being dragged in the branch foldout, to merge into the current branch.
#[derive(Clone)]
struct DraggedBranch {
    name: String,
    label: String,
    into: String,
    colors: Palette,
}

impl Render for DraggedBranch {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::controls::drag_label(
            format!("Merge {} into {}", self.label, self.into),
            self.colors,
            cx,
        )
    }
}

/// Dialogs that always label their dismiss button Close, even beside another action.
pub(super) fn primary_free(overlay: Overlay) -> bool {
    matches!(overlay, Overlay::Error)
}

fn local_action_label(action: &desktop_core::LocalAction) -> Option<&'static str> {
    use desktop_core::{HistoryEdit, LocalAction};
    Some(match action {
        LocalAction::ApplyAssisted(_) => "Apply proposed commits",
        LocalAction::Synchronize(review) => review.label(),
        LocalAction::Merge(review) => {
            if review.squash {
                "Squash and merge"
            } else {
                "Merge branch"
            }
        }
        LocalAction::Rebase { .. } => "Rebase branch",
        LocalAction::Reset(_) => "Reset branch",
        LocalAction::AcknowledgeOperation(_) => "Clear operation record",
        LocalAction::ResumeRecursivePull(_) => "Resume recursive pull",
        LocalAction::DismissRecursivePull(_) => "Clear pull record",
        LocalAction::ResumeOperation(review) => review.label(),
        LocalAction::Replay(review) => review.kind.label(),
        LocalAction::EditHistory { edit, .. } => match edit {
            HistoryEdit::Squash { .. } => "Squash commits",
            HistoryEdit::Reorder { .. } => "Reorder commits",
        },
        LocalAction::CherryPickTo { .. } => "Cherry-pick",
        // Desktop's undo warning continues; it has no separate confirmation otherwise.
        LocalAction::UndoCommit => "Continue",
        LocalAction::EditRemote(review) => review.edit.label(),
        _ => return None,
    })
}

/// Desktop's `.dialog-footer button { min-width: 120px }`.
const DIALOG_BUTTON_MIN_WIDTH: f32 = 120.;

/// A dialog's default action; see [`Shell::dialog_action`].
pub(super) struct DialogAction {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) enabled: bool,
    pub(super) run: fn(&mut Shell, &mut Window, &mut Context<Shell>),
}

/// A deferred action on the shell, such as a branch context-menu item.
pub(super) type ShellAction = Box<dyn Fn(&mut Shell, &mut Window, &mut Context<Shell>)>;

/// Desktop's repository list indicators: an up and/or down arrow when the checked-out branch
/// is ahead of or behind its upstream, and a dot for uncommitted changes.
fn repository_indicators((ahead, behind, changed): (u64, u64, bool), colors: Palette) -> gpui::Div {
    let arrows = (ahead > 0 || behind > 0).then(|| {
        let commits = |count: u64| {
            if count == 1 {
                "1 commit".to_owned()
            } else {
                format!("{count} commits")
            }
        };
        let mut parts = Vec::new();
        if behind > 0 {
            parts.push(format!("{} behind", commits(behind)));
        }
        if ahead > 0 {
            parts.push(format!("{} ahead of", commits(ahead)));
        }
        div()
            .id("ahead-behind")
            .role(Role::Image)
            .aria_label(format!(
                "The currently checked out branch is {} its tracked branch.",
                parts.join(" and ")
            ))
            // Desktop's pill: 13px high on Windows, round ends, 12px arrows.
            .flex()
            .items_center()
            .h(px(13.))
            .px(px(3.))
            .rounded(px(7.))
            .bg(colors.badge)
            .when(ahead > 0, |el| {
                el.child(octicon(Octicon::ARROW_UP, colors.badge_text).size(px(12.)))
            })
            .when(behind > 0, |el| {
                el.child(octicon(Octicon::ARROW_DOWN, colors.badge_text).size(px(12.)))
            })
    });
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .children(arrows)
        .when(changed, |el| {
            el.child(
                div()
                    .id("change-indicator")
                    .role(Role::Image)
                    .aria_label("There are uncommitted changes in this repository")
                    .child(octicon(Octicon::DOT_FILL, colors.accent).size(px(12.))),
            )
        })
}

/// Height of a theme swatch picture; Desktop's pictures are 228×120 and fill the card's width.
const SWATCH_HEIGHT: f32 = 50.;

/// Desktop's theme swatch picture. System splits light and dark down the middle; the
/// port's high-contrast theme uses the dark picture.
fn theme_picture(theme: Theme) -> gpui::AnyElement {
    let picture = |image: std::sync::Arc<gpui::Image>| {
        gpui::img(image)
            .w_full()
            .h(px(SWATCH_HEIGHT))
            .object_fit(gpui::ObjectFit::Cover)
    };
    match theme {
        Theme::Light => picture(crate::illustrations::theme_light()).into_any_element(),
        Theme::Dark | Theme::HighContrast => {
            picture(crate::illustrations::theme_dark()).into_any_element()
        }
        // Each half shows its own side of a full-width picture.
        Theme::System => {
            let half = |image: std::sync::Arc<gpui::Image>, right: bool| {
                div()
                    .w(gpui::relative(0.5))
                    .h_full()
                    .flex()
                    .when(right, |half| half.justify_end())
                    .overflow_hidden()
                    .child(
                        gpui::img(image)
                            .flex_none()
                            .w(gpui::relative(2.))
                            .h(px(SWATCH_HEIGHT))
                            .object_fit(gpui::ObjectFit::Cover),
                    )
            };
            div()
                .flex()
                .w_full()
                .h(px(SWATCH_HEIGHT))
                .child(half(crate::illustrations::theme_light(), false))
                .child(half(crate::illustrations::theme_dark(), true))
                .into_any_element()
        }
    }
}

/// Desktop's h2 inside an Options section (Theme, Formatting, Miscellaneous).
pub(super) fn preference_group_heading(id: &'static str, label: &'static str) -> gpui::AnyElement {
    div()
        .id(id)
        .role(Role::Heading)
        .aria_level(3)
        .pt_1()
        .type_title()
        .child(text!(label))
        .into_any_element()
}
