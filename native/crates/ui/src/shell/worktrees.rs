use super::*;
use desktop_core::{CreateWorktree, WorktreeEdit, WorktreeEditResult};

impl Shell {
    pub(super) fn open_worktrees(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = access.service.clone();
        self.open(Overlay::Worktrees, window, cx);
        self.dialog.worktree_list = None;
        let worker = cx.background_spawn(async move {
            let id = registration.id;
            (
                id,
                service.worktrees(&registration, &CancelToken::default()),
            )
        });
        self.dialog.worktree_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (id, result) = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if shell.overlay == Some(Overlay::Worktrees) && shell.active == Some(id) {
                    shell.dialog.worktree_task.take();
                    shell.dialog.worktree_list = Some(result.map_err(String::from));
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn worktree_list_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        let Some(result) = &self.dialog.worktree_list else {
            return panel
                .child(status(
                    "worktrees-loading",
                    "Reading linked worktrees…",
                    false,
                    colors,
                ))
                .into_any_element();
        };
        let entries = match result {
            Ok(entries) => entries,
            Err(message) => {
                return panel
                    .child(status("worktrees-error", message.clone(), true, colors))
                    .into_any_element();
            }
        };
        let can_create = self.inspection().is_some_and(|inspection| {
            inspection.operation.is_none() && inspection.status.head.is_some()
        });
        panel
            .child(
                div()
                    .id("linked-worktree-list")
                    .role(Role::List)
                    .aria_label("Repository worktrees")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(entries.iter().enumerate().map(|(index, entry)| {
                        let title = entry.branch.clone().unwrap_or_else(|| {
                            entry.head.as_ref().map_or("No commit".into(), |head| {
                                format!("Detached · {}", head.short())
                            })
                        });
                        let folder = entry.path.clone();
                        let moving = entry.clone();
                        let removing = entry.clone();
                        let editable = entry.available
                            && !entry.locked
                            && !entry.main
                            && !entry.current
                            && self
                                .inspection()
                                .is_some_and(|inspection| inspection.operation.is_none());
                        let mut details = vec![if entry.main {
                            "Main worktree"
                        } else {
                            "Linked worktree"
                        }];
                        if entry.locked {
                            details.push("Locked");
                        }
                        if !entry.available {
                            details.push("Unavailable");
                        }
                        if entry.current {
                            details.push("Current");
                        }
                        div()
                            .flex()
                            .flex_col()
                            .p_2()
                            .rounded_sm()
                            .bg(colors.background)
                            .child(
                                button(
                                    ("open-worktree-entry", index),
                                    title,
                                    entry.available && !entry.current,
                                    colors,
                                    cx.listener(move |this, _, window, cx| {
                                        this.dismiss(window, cx);
                                        this.open_folder(
                                            RepositoryFolder::Dropped(folder.clone()),
                                            window,
                                            cx,
                                        );
                                    }),
                                )
                                .role(Role::ListItem)
                                .aria_selected(entry.current)
                                .aria_description(entry.path.to_string_lossy().into_owned())
                                .truncate(),
                            )
                            .child(
                                div()
                                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                    .text_color(colors.muted)
                                    .truncate()
                                    .child(entry.path.to_string_lossy().into_owned()),
                            )
                            .child(
                                div()
                                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                    .text_color(colors.muted)
                                    .child(details.join(" · ")),
                            )
                            .when(editable, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .pt_1()
                                        .child(
                                            button(
                                                ("move-worktree-entry", index),
                                                "Move…",
                                                true,
                                                colors,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.dialog.worktree_choice =
                                                        Some(moving.clone());
                                                    this.open(Overlay::MoveWorktree, window, cx);
                                                }),
                                            )
                                            .aria_description(
                                                entry.path.to_string_lossy().into_owned(),
                                            ),
                                        )
                                        .child(
                                            button(
                                                ("remove-worktree-entry", index),
                                                "Remove…",
                                                true,
                                                colors,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.dialog.worktree_choice =
                                                        Some(removing.clone());
                                                    this.open(Overlay::RemoveWorktree, window, cx);
                                                }),
                                            )
                                            .aria_description(
                                                entry.path.to_string_lossy().into_owned(),
                                            ),
                                        ),
                                )
                            })
                    })),
            )
            .child(button(
                "create-worktree-menu",
                "New worktree…",
                can_create,
                colors,
                cx.listener(|this, _, window, cx| {
                    this.local_optional
                        .update(cx, |field, cx| field.set_value("", window, cx));
                    this.open(Overlay::CreateWorktree, window, cx);
                }),
            ))
            .into_any_element()
    }

    pub(super) fn edit_worktree_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(entry) = self.dialog.worktree_choice.as_ref() else {
            return div().into_any_element();
        };
        let moving = self.overlay == Some(Overlay::MoveWorktree);
        let enabled =
            self.activity().idle() && (!moving || !self.search.read(cx).value().trim().is_empty());
        div().flex().flex_col().gap_2()
            .child(text!(entry.path.to_string_lossy().into_owned()))
            .when(moving, |panel| panel.child(crate::controls::field("New folder path", colors).child(Input::new(&self.search).aria_label("New worktree location"))))
            .when(!moving, |panel| panel.child(text!("Remove the linked checkout and its saved repository entry. Its branch remains in Git.")))
            .child(button(
                "apply-worktree-edit", if moving { "Move linked worktree" } else { "Remove linked worktree" },
                enabled, colors, cx.listener(|this, _, window, cx| this.edit_linked_worktree(window, cx)),
            )).into_any_element()
    }

    fn edit_linked_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity().busy() || self.search.read(cx).is_composing() {
            return;
        }
        let edit = match self.overlay {
            Some(Overlay::MoveWorktree) => {
                WorktreeEdit::Move(self.search.read(cx).value().trim().into())
            }
            Some(Overlay::RemoveWorktree) => WorktreeEdit::Remove,
            _ => return,
        };
        let Some(entry) = self.dialog.worktree_choice.clone() else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = access.service.clone();
        self.dismiss(window, cx);
        self.notice = Some("Updating the linked worktree…".into());
        let worker = cx.background_spawn(async move {
            service.edit_worktree(&registration, &entry, edit, &CancelToken::default())
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                let message = match result {
                    Ok(WorktreeEditResult::Moved(registration)) => {
                        if let Some(registration) = registration {
                            shell.remember_registration(registration);
                        }
                        "Linked worktree moved.".into()
                    }
                    Ok(WorktreeEditResult::Removed(id)) => {
                        if let Some(id) = id {
                            if let Some(access) = &mut shell.services.repositories {
                                access
                                    .registrations
                                    .retain(|registration| registration.id != id);
                            }
                            shell.unavailable_repositories.remove(&id);
                        }
                        "Linked worktree removed. Its branch remains in Git.".into()
                    }
                    Err(error) => error.message.into(),
                };
                shell.notice = Some(message);
                shell.open_worktrees(window, cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn create_worktree_view(&self, colors: Palette) -> gpui::AnyElement {
        let head = self
            .inspection()
            .and_then(|inspection| inspection.status.head.as_ref());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(head, |panel, head| {
                panel.child(text!(format!("Start a new branch at {}", head.short())))
            })
            .child(
                crate::controls::field("New folder path", colors)
                    .child(Input::new(&self.search).aria_label("New worktree folder path")),
            )
            .child(
                crate::controls::field("New branch name", colors)
                    .child(Input::new(&self.local_optional).aria_label("New worktree branch name")),
            )
            .into_any_element()
    }

    pub(super) fn create_linked_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay != Some(Overlay::CreateWorktree)
            || self.activity().busy()
            || self.search.read(cx).is_composing()
            || self.local_optional.read(cx).is_composing()
        {
            return;
        }
        let Some(base) = self
            .inspection()
            .and_then(|inspection| inspection.status.head.clone())
        else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let service = access.service.clone();
        let request = CreateWorktree {
            path: self.search.read(cx).value().trim().into(),
            branch: self.local_optional.read(cx).value().trim().to_owned(),
            base,
        };
        self.dismiss(window, cx);
        self.notice = Some("Creating the linked worktree…".into());
        let worker = cx.background_spawn(async move {
            service.create_worktree(&registration, request, &CancelToken::default())
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                match result {
                    Ok(path) => {
                        shell.notice = None;
                        shell.open_folder(RepositoryFolder::Dropped(path), window, cx);
                    }
                    Err(error) => shell.notify_error(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}
