use super::*;
use crate::controls::{Octicon, metrics, octicon};
use desktop_core::{
    CherryPickDestination, HistoryEdit, LocalAction, MergeRelation, OperationDetails,
    OperationStep, Reference, ReplayKind,
};

pub(super) enum HistoryDestination {
    CherryPick {
        commits: Vec<ObjectId>,
        base: Option<ObjectId>,
    },
    Reorder {
        commits: Vec<ObjectId>,
        targets: Vec<(ObjectId, String)>,
    },
    PullRebase {
        repository: RepositoryId,
        selected: Box<desktop_core::PullRebaseReview>,
    },
}

enum Review {
    Start(Reference, bool),
    Rebase(Reference),
    Replay(ReplayKind, Vec<ObjectId>),
    CherryPickTo(CherryPickDestination, Vec<ObjectId>),
    EditHistory(HistoryEdit),
    Reset(ObjectId),
    Resume(OperationStep, OperationDetails),
}

impl Shell {
    pub(super) fn open_history_destination(
        &mut self,
        choice: HistoryDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(Overlay::HistoryDestination, window, cx);
        self.dialog.history_destination = Some(choice);
        cx.notify();
    }

    pub(super) fn preview_history_edit(
        &mut self,
        edit: HistoryEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.queue_operation_review(Review::EditHistory(edit), window, cx);
    }

    pub(super) fn history_destination_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let panel = div().flex().flex_col().gap_2();
        match self.dialog.history_destination.as_ref() {
            Some(HistoryDestination::CherryPick { base, .. }) => {
                let name = self.search.read(cx).value().trim().to_owned();
                let mut panel = panel
                    .child(text!("Choose a local branch, or enter a new branch name and choose its starting point.")).child(crate::controls::field("New cherry-pick branch name", colors).child(crate::controls::text_input(&self.search, colors).aria_label("New cherry-pick branch name")));
                if let Some(base) = base.as_ref().filter(|_| !name.is_empty()) {
                    let base = base.clone();
                    panel = panel.child(button(
                        "new-pick-from-parent",
                        format!("Create from parent {}", base.short()),
                        true,
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            this.choose_cherry_pick_destination(
                                None,
                                Some(base.clone()),
                                window,
                                cx,
                            )
                        }),
                    ));
                }
                let references = self
                    .inspection()
                    .into_iter()
                    .flat_map(|inspection| &inspection.refs);
                let branches = references.filter_map(|reference| {
                    let branch = reference.name.strip_prefix("refs/heads/")?;
                    let active = self
                        .inspection()
                        .and_then(|inspection| inspection.status.branch.as_deref())
                        == Some(branch);
                    let label = if !name.is_empty() {
                        format!("Create from {branch}")
                    } else if active {
                        format!("{branch} (current)")
                    } else {
                        branch.to_owned()
                    };
                    let enabled = !name.is_empty() || active || reference.worktree.is_none();
                    Some((reference.clone(), label, enabled))
                });
                panel
                    .children(
                        branches
                            .enumerate()
                            .map(|(index, (reference, label, enabled))| {
                                button(
                                    ("cherry-pick-destination", index),
                                    label,
                                    enabled,
                                    colors,
                                    cx.listener(move |this, _, window, cx| {
                                        this.choose_cherry_pick_destination(
                                            Some(reference.clone()),
                                            None,
                                            window,
                                            cx,
                                        )
                                    }),
                                )
                            }),
                    )
                    .into_any_element()
            }
            Some(HistoryDestination::Reorder { commits, targets }) => {
                let commits = commits.clone();
                panel.child(text!("Git replays commits from oldest to newest. Choose where the selected commits should be replayed."))
                    .child(button("reorder-to-tip", "Move to branch tip", true, colors,
                        cx.listener({
                            let commits = commits.clone();
                            move |this, _, window, cx| {
                                this.dismiss(window, cx);
                                this.preview_history_edit(HistoryEdit::Reorder { commits: commits.clone(), before: None }, window, cx);
                            }
                        })))
                    .children(targets.iter().enumerate().map(|(index, (target, summary))| {
                        let commits = commits.clone();
                        let target = target.clone();
                        button(("reorder-before", index), format!("Before {} · {summary}", target.short()), true, colors,
                            cx.listener(move |this, _, window, cx| {
                                this.dismiss(window, cx);
                                this.preview_history_edit(HistoryEdit::Reorder { commits: commits.clone(), before: Some(target.clone()) }, window, cx);
                            }))
                    })).into_any_element()
            }
            Some(HistoryDestination::PullRebase {
                repository,
                selected,
            }) => {
                let desktop_core::PullRebaseReview {
                    source,
                    expected,
                    review,
                    summaries,
                } = selected.as_ref();
                let order = Self::pull_rebase_order(&self.search.read(cx).value(), &review.commits);
                let source = source.clone();
                let expected = expected.clone();
                let plan = review.clone();
                let repository = *repository;
                panel
                    .child(text!(format!(
                        "Rebase {} onto {} ({}).",
                        review.branch,
                        source.name,
                        source.object.short()
                    )))
                    .child(text!(
                        "Enter each commit number once, in the order Git should replay the commits."
                    ))
                    .children(review.commits.iter().enumerate().map(|(index, id)| {
                        div().id(("pull-rebase-commit", index)).child(text!(format!(
                            "{} · {} · {}",
                            index + 1,
                            id.short(),
                            summaries.get(index).map_or("", String::as_str)
                        )))
                    }))
                    .child(
                        crate::controls::field("Rebase commit order", colors).child(
                            crate::controls::text_input(&self.search, colors)
                                .aria_label("Rebase commit order"),
                        ),
                    )
                    .child(button(
                        "apply-pull-rebase",
                        "Start interactive rebase",
                        order.is_some(),
                        colors,
                        cx.listener(move |this, _, window, cx| {
                            let Some(order) = Self::pull_rebase_order(
                                &this.search.read(cx).value(),
                                &plan.commits,
                            ) else {
                                return;
                            };
                            let Some(registration) = this
                                .active
                                .filter(|id| *id == repository)
                                .and_then(|id| this.registration(id))
                                .cloned()
                            else {
                                return;
                            };
                            this.execute_local_request(
                                registration,
                                LocalRequest {
                                    expected: expected.clone(),
                                    action: LocalAction::ApplyPullRebase {
                                        source: source.clone(),
                                        review: plan.clone(),
                                        order,
                                    },
                                },
                                window,
                                cx,
                            );
                        }),
                    ))
                    .into_any_element()
            }
            None => panel.into_any_element(),
        }
    }

    fn pull_rebase_order(input: &str, commits: &[ObjectId]) -> Option<Vec<ObjectId>> {
        let mut used = HashSet::new();
        let ordered = input
            .split_ascii_whitespace()
            .map(|number| {
                let index = number.parse::<usize>().ok()?.checked_sub(1)?;
                used.insert(index).then_some(())?;
                commits.get(index).cloned()
            })
            .collect::<Option<Vec<_>>>()?;
        (ordered.len() == commits.len()).then_some(ordered)
    }

    fn choose_cherry_pick_destination(
        &mut self,
        reference: Option<Reference>,
        base: Option<ObjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(HistoryDestination::CherryPick { commits, .. }) =
            self.dialog.history_destination.as_ref()
        else {
            return;
        };
        if self.search.read(cx).is_composing() {
            return;
        }
        let name = self.search.read(cx).value().trim().to_owned();
        let destination = if name.is_empty() {
            reference.map(CherryPickDestination::Existing)
        } else {
            base.or_else(|| reference.map(|reference| reference.object))
                .map(|start| CherryPickDestination::New { name, start })
        };
        if let Some(destination) = destination {
            let commits = commits.clone();
            self.dismiss(window, cx);
            self.queue_operation_review(Review::CherryPickTo(destination, commits), window, cx);
        }
    }

    pub(super) fn preview_reset(
        &mut self,
        target: ObjectId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.queue_operation_review(Review::Reset(target), window, cx);
    }
    pub(super) fn open_squash_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open(Overlay::SquashBranches, window, cx);
    }
    pub(super) fn open_rebase_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity().idle()
            && self.inspection().is_some_and(|inspection| {
                inspection.operation.is_none()
                    && inspection.status.branch.is_some()
                    && inspection.status.head.is_some()
            })
        {
            self.open(Overlay::RebaseBranches, window, cx);
        }
    }
    pub(super) fn open_merge_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity().idle()
            && self.inspection().is_some_and(|inspection| {
                inspection.operation.is_none()
                    && inspection.status.branch.is_some()
                    && inspection.status.head.is_some()
            })
        {
            self.open(Overlay::MergeBranches, window, cx);
        }
    }

    /// Desktop's choose-branch dialogs select a branch first and show what the operation will
    /// do in the footer, from the branch comparison.
    pub(super) fn choose_merge_branch(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.overlay,
            Some(Overlay::MergeBranches | Overlay::SquashBranches | Overlay::RebaseBranches)
        ) || self
            .dialog
            .merge_choice
            .as_ref()
            .is_some_and(|choice| choice.name == name)
        {
            return;
        }
        let Some(inspection) = self.inspection() else {
            return;
        };
        let (Some(head), Some(reference)) = (
            inspection.status.head.clone(),
            inspection
                .refs
                .iter()
                .find(|reference| reference.name == name)
                .cloned(),
        ) else {
            return;
        };
        let registration = self.active.and_then(|id| self.registration(id)).cloned();
        let service = Arc::clone(&self.services.repositories.service);
        let Some(registration) = registration else {
            return;
        };
        let range = desktop_core::ComparisonRange {
            head,
            branch: name.into(),
            base: reference.object.clone(),
        };
        let cancel = CancelToken::default();
        let worker_cancel = cancel.clone();
        let worker = cx.background_spawn(async move {
            service
                .compare(&registration, &range, &worker_cancel)
                .map(|result| (result.ahead.0, result.behind.0))
                .map_err(|error| match error {
                    desktop_core::HistoryReadError::Failed(message) => message,
                    desktop_core::HistoryReadError::Stale => {
                        "The repository changed. Choose the branch again.".to_owned()
                    }
                })
        });
        let chosen = name.to_owned();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                if let Some(choice) = &mut shell.dialog.merge_choice
                    && choice.name == chosen
                {
                    choice.counts = Some(result);
                    choice.task = None;
                    cx.notify();
                }
            });
        });
        self.dialog.merge_choice = Some(MergeChoice {
            name: name.to_owned(),
            counts: None,
            task: Some((task, cancel)),
        });
        cx.notify();
    }

    /// The footer line of the choose-branch dialog, in Desktop's wording.
    /// Desktop's DropdownSelectButton in the merge dialog: the chosen operation runs from the
    /// wide part, and the arrow opens the list of operations to switch between.
    pub(super) fn merge_operation_button(
        &self,
        overlay: Overlay,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let action = self.dialog_action(overlay, cx);
        let (id, label, enabled) = action.as_ref().map_or(
            ("confirm-local-action", "Create a merge commit", false),
            |action| (action.id, action.label, action.enabled),
        );
        let run = action.map(|action| action.run);
        let divider = colors.button_text.opacity(0.3);
        div()
            .id("merge-operation")
            .relative()
            .flex()
            .flex_row()
            .w_full()
            .child(
                crate::controls::primary_button(
                    id,
                    label,
                    enabled,
                    colors,
                    cx.listener(move |this, _, window, cx| {
                        if let Some(run) = run {
                            run(this, window, cx);
                        }
                    }),
                )
                .flex_1()
                .min_w_0()
                .justify_center()
                .rounded_r_none(),
            )
            .child(
                crate::controls::primary_button_frame(
                    "merge-options",
                    "Merge options",
                    !self.quitting,
                    colors,
                    cx.listener(|this, _, _, cx| {
                        this.dialog.merge_options_open = !this.dialog.merge_options_open;
                        cx.notify();
                    }),
                )
                .aria_expanded(self.dialog.merge_options_open)
                // Assistive technology opens and closes the menu by expanding the button.
                .on_a11y_action(gpui::accesskit::Action::Expand, {
                    let shell = cx.weak_entity();
                    move |_, _, cx| {
                        shell
                            .update(cx, |this, cx| {
                                this.dialog.merge_options_open = true;
                                cx.notify();
                            })
                            .ok();
                    }
                })
                .on_a11y_action(gpui::accesskit::Action::Collapse, {
                    let shell = cx.weak_entity();
                    move |_, _, cx| {
                        shell
                            .update(cx, |this, cx| {
                                this.dialog.merge_options_open = false;
                                cx.notify();
                            })
                            .ok();
                    }
                })
                .flex_none()
                .w(px(30.))
                .justify_center()
                .rounded_l_none()
                .border_l_1()
                .border_color(divider)
                .child(octicon(Octicon::TRIANGLE_DOWN, colors.button_text).size(px(12.))),
            )
            .children(self.merge_options_menu(overlay, colors, cx))
            .into_any_element()
    }

    fn merge_options_menu(
        &self,
        overlay: Overlay,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.dialog.merge_options_open {
            return None;
        }
        // Desktop's getMergeOptions.
        let options = [
            (
                Overlay::MergeBranches,
                "Create a merge commit",
                "The commits from the selected branch will be added to the current branch via a merge commit.",
            ),
            (
                Overlay::SquashBranches,
                "Squash and merge",
                "The commits in the selected branch will be combined into one commit in the current branch.",
            ),
            (
                Overlay::RebaseBranches,
                "Rebase",
                "The commits from the selected branch will be rebased and added to the current branch.",
            ),
        ];
        let menu = div()
            .id("merge-options-menu")
            .role(Role::Menu)
            .aria_label("Merge options")
            .occlude()
            .w(px(380.))
            .py_1()
            .flex()
            .flex_col()
            .rounded(px(metrics::BUTTON_RADIUS))
            .border_1()
            .border_color(colors.border_strong)
            .bg(colors.background)
            .text_color(colors.text)
            .shadow_lg()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.dialog.merge_options_open = false;
                cx.notify();
            }))
            .children(options.into_iter().enumerate().map(
                |(index, (target, label, description))| {
                    let checked = target == overlay;
                    div()
                        .id(("merge-option", index))
                        .role(Role::MenuItemRadio)
                        .aria_label(label)
                        .aria_toggled(if checked {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .flex()
                        .gap_2()
                        .px(px(10.))
                        .py(px(8.))
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .focus(|row| row.bg(colors.hover))
                        .hover(|row| row.bg(colors.hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.switch_merge_operation(target, window, cx)
                        }))
                        .child(
                            div()
                                .flex_none()
                                .size(px(16.))
                                .when(checked, |el| el.child(octicon(Octicon::CHECK, colors.text))),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .type_strong()
                                        .child(gpui::Text::new_inaccessible(label.into())),
                                )
                                .child(
                                    div()
                                        .type_small()
                                        .text_color(colors.muted)
                                        .whitespace_normal()
                                        .child(gpui::Text::new_inaccessible(description.into())),
                                ),
                        )
                },
            ));
        // Under the button's right end, as Desktop's options list opens.
        Some(
            div()
                .absolute()
                .right_0()
                .bottom(px(-4.))
                .child(
                    gpui::deferred(
                        gpui::anchored()
                            .anchor(gpui::Anchor::TopRight)
                            .snap_to_window_with_margin(px(8.))
                            .child(menu),
                    )
                    .with_priority(2),
                )
                .into_any_element(),
        )
    }

    /// Switches the merge dialog to another operation, as Desktop's DropdownSelectButton
    /// does, keeping the chosen branch and recomputing its status.
    pub(super) fn switch_merge_operation(
        &mut self,
        target: Overlay,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dialog.merge_options_open = false;
        if self.overlay == Some(target) {
            cx.notify();
            return;
        }
        let chosen = self.dialog.merge_choice.take().map(|choice| choice.name);
        self.overlay = Some(target);
        if let Some(name) = chosen {
            self.choose_merge_branch(&name, window, cx);
        }
        cx.notify();
    }

    pub(super) fn merge_choice_status(&self, overlay: Overlay) -> Option<(String, bool)> {
        let choice = self.dialog.merge_choice.as_ref()?;
        let current = self.current_branch_label();
        let branch = choice
            .name
            .strip_prefix("refs/heads/")
            .or_else(|| choice.name.strip_prefix("refs/remotes/"))
            .unwrap_or(&choice.name);
        let rebase = overlay == Overlay::RebaseBranches;
        let plural = |count: u64| if count == 1 { "commit" } else { "commits" };
        Some(match &choice.counts {
            None => (
                format!(
                    "Checking for ability to {} automatically…",
                    if rebase { "rebase" } else { "merge" }
                ),
                false,
            ),
            Some(Err(message)) => (message.clone(), false),
            Some(Ok((ahead, behind))) if rebase && *behind > 0 && *ahead > 0 => (
                format!(
                    "This will update {current} by applying its {ahead} {} on top of {branch}",
                    plural(*ahead)
                ),
                true,
            ),
            Some(Ok((_, behind))) if !rebase && *behind > 0 => (
                format!(
                    "This will merge {behind} {} from {branch} into {current}",
                    plural(*behind)
                ),
                true,
            ),
            Some(Ok(_)) => (
                format!("{current} is already up to date with {branch}"),
                false,
            ),
        })
    }

    pub(super) fn confirm_merge_choice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(overlay) = self.overlay else {
            return;
        };
        if self
            .merge_choice_status(overlay)
            .is_some_and(|(_, ready)| ready)
            && let Some(name) = self
                .dialog
                .merge_choice
                .as_ref()
                .map(|choice| choice.name.clone())
        {
            self.preview_merge_branch(&name, window, cx);
        }
    }

    pub(super) fn preview_merge_branch(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rebase = self.overlay == Some(Overlay::RebaseBranches);
        let squash = self.overlay == Some(Overlay::SquashBranches);
        if !rebase && !squash && self.overlay != Some(Overlay::MergeBranches) {
            return;
        }
        let Some(source) = self
            .inspection()
            .and_then(|inspection| {
                inspection
                    .refs
                    .iter()
                    .find(|reference| reference.name == name)
            })
            .cloned()
        else {
            return;
        };
        self.dismiss(window, cx);
        self.queue_operation_review(
            if rebase {
                Review::Rebase(source)
            } else {
                Review::Start(source, squash)
            },
            window,
            cx,
        );
    }

    /// Desktop's compare call to action: merge the compared branch into the current one.
    pub(super) fn merge_compared_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.compared_branch(cx) else {
            return;
        };
        if !self.activity().navigable() {
            return;
        }
        let Some(source) = self
            .inspection()
            .filter(|inspection| inspection.operation.is_none())
            .and_then(|inspection| {
                inspection
                    .refs
                    .iter()
                    .find(|reference| reference.name == name)
            })
            .cloned()
        else {
            return;
        };
        self.queue_operation_review(Review::Start(source, false), window, cx);
    }

    /// Desktop's drag-to-merge: a branch dropped on the current branch starts a merge review.
    pub(super) fn merge_dropped_branch(
        &mut self,
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = self
            .inspection()
            .filter(|inspection| {
                inspection.operation.is_none()
                    && inspection.status.branch.is_some()
                    && inspection.status.head.is_some()
            })
            .and_then(|inspection| {
                inspection
                    .refs
                    .iter()
                    .find(|reference| reference.name == name)
            })
            .cloned()
        else {
            return;
        };
        self.dismiss(window, cx);
        self.queue_operation_review(Review::Start(source, false), window, cx);
    }

    pub(super) fn preview_operation_step(
        &mut self,
        step: OperationStep,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(operation) = self
            .inspection()
            .and_then(|inspection| inspection.operation.clone())
        else {
            return;
        };
        if operation.native_actions {
            self.queue_operation_review(Review::Resume(step, operation), window, cx);
        }
    }

    pub(super) fn preview_replay(
        &mut self,
        kind: ReplayKind,
        commits: Vec<ObjectId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.queue_operation_review(Review::Replay(kind, commits), window, cx);
    }

    fn queue_operation_review(
        &mut self,
        review: Review,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.activity().navigable() {
            return;
        }
        let Some(expected) = self
            .inspection()
            .map(|inspection| inspection.status.clone())
        else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        self.notice = Some("Reviewing the Git operation…".into());
        let service = access.service.clone();
        let worker = cx.background_spawn(async move {
            let cancel = CancelToken::default();
            let result = (|| -> Result<(LocalRequest, String), String> {
                let (action, detail) = match review {
                    Review::EditHistory(edit) => {
                        let review = service.review_history_edit(&registration, &edit, &expected, &cancel)?;
                        let basis = review.history.as_ref().ok_or("Git did not report an editable range.")?;
                        let base = review.rebase.as_ref().ok_or("Git did not report the retained parent.")?;
                        let todo = review.commits.iter().enumerate().map(|(index, id)| {
                            let action = if basis.squash.contains(&index) && index != basis.squash.start {
                                "Squash"
                            } else { "Pick" };
                            format!("{action} {}", id.short())
                        }).collect::<Vec<_>>().join("\n");
                        let policy = if basis.squash.is_empty() {
                            "Git keeps each commit’s original author and message."
                        } else {
                            "Git combines the selected messages and keeps the first replayed author for the squash commit."
                        };
                        let publication = basis.publication.as_ref().map(|published| {
                            format!("\n\n{} commits in this range are in the fetched upstream at {}. This changes the local branch. Updating the upstream would require a separate force-push review.",
                                published.affected_commits, published.upstream_tip.short())
                        }).unwrap_or_default();
                        let detail = format!(
                            "Rewrite {} ({}) after {}. Git will retain the old tip as a recovery ref.\n{policy}{publication}\n\n{todo}",
                            review.branch, review.head.short(), base.fork.short(),
                        );
                        (LocalAction::EditHistory { edit, review }, detail)
                    }
                    Review::CherryPickTo(destination, commits) => {
                        let review = service.review_cherry_pick_destination(&registration, &destination, &commits, &expected, &cancel)?;
                        let ordered = review.commits.iter().map(ObjectId::short).collect::<Vec<_>>().join("\n");
                        let verb = if matches!(destination, CherryPickDestination::New { .. }) { "Create and cherry-pick onto" } else { "Cherry-pick onto" };
                        let after = review.return_to.as_ref().map(|position| format!(
                            "\n\nGit will return to {} after completion or abort when its reviewed tip is still available.", position.branch,
                        )).unwrap_or_default();
                        let detail = format!(
                            "{verb} {} ({}).\n\nGit will apply these commits in order:\n{ordered}{after}",
                            review.branch, review.head.short(),
                        );
                        (LocalAction::CherryPickTo { destination, review }, detail)
                    }
                    Review::Start(source, squash) => {
                        let review = if squash {
                            service.review_squash_merge(&registration, &source, &expected, &cancel)?
                        } else {
                            service.review_merge(&registration, &source, &expected, &cancel)?
                        };
                        let hint = match review.relation {
                            MergeRelation::UpToDate => "The current branch already contains the selected branch.",
                            _ if squash => "Git will combine the incoming changes in one commit with the current tip as its sole parent.",
                            MergeRelation::FastForward => "Git can fast-forward the current branch.",
                            MergeRelation::Diverged => "Git will attempt a two-parent merge. Conflicts, if any, will appear in Changes.",
                        };
                        let branch = expected.branch.as_deref().unwrap_or("HEAD");
                        let source = source.name.strip_prefix("refs/heads/")
                            .or_else(|| source.name.strip_prefix("refs/remotes/"))
                            .unwrap_or(&source.name);
                        let action = if squash { "Squash and merge" } else { "Merge" };
                        let detail = format!(
                            "{action} {source} ({}) into {branch} ({}).\n\nMerge base {} · {} incoming commits · {} paths changed on both sides.\n{hint}",
                            review.source.object.short(), review.head.short(), review.base.short(),
                            review.incoming_commits, review.overlapping_paths,
                        );
                        (LocalAction::Merge(review), detail)
                    }
                    Review::Rebase(source) => {
                        let review = service.review_rebase(&registration, &source, &expected, &cancel)?;
                        let basis = review.rebase.as_ref().ok_or("Git did not report a rebase target.")?;
                        let ordered = review.commits.iter().map(ObjectId::short).collect::<Vec<_>>().join("\n");
                        let detail = format!(
                            "Rebase {} ({}) onto {} ({}).\n\nGit will replay the following unpublished commits in order:\n{ordered}",
                            review.branch, review.head.short(), source.name, basis.onto.short(),
                        );
                        (LocalAction::Rebase { source, review }, detail)
                    }
                    Review::Resume(step, operation) => {
                        let review = service.review_operation_step(&registration, &step, &operation, &expected, &cancel)?;
                        let detail = match &step {
                            OperationStep::Stage(path) => format!(
                                "Stage the current contents of {path} as the conflict resolution. If you deleted it, stage the deletion."
                            ),
                            OperationStep::Continue => {
                                let staged = expected.changes.iter().filter(|change| change.is_staged())
                                    .map(|change| change.path.to_string()).collect::<Vec<_>>().join("\n");
                                if staged.is_empty() {
                                    format!("Continue {} with the reviewed index.", operation.kind.label().to_lowercase())
                                } else {
                                    format!("Continue {} with these staged paths:\n{staged}", operation.kind.label().to_lowercase())
                                }
                            }
                            OperationStep::Abort => "Abort this operation and restore the original branch tip. Git will discard changes made to the operation paths.".into(),
                            OperationStep::Skip => "Skip this commit and continue applying any remaining commits in the reviewed sequence.".into(),
                        };
                        (LocalAction::ResumeOperation(review), detail)
                    }
                    Review::Reset(target) => {
                        let review = service.review_reset(&registration, &target, &expected, &cancel)?;
                        let commits = review.removed_commits.iter().map(ObjectId::short).collect::<Vec<_>>().join("\n");
                        let detail = format!(
                            "Move {} from {} to {} and update the index. Working files stay in place. The old tip will be retained under refs/desktop-native/reset/{}.\n\nCommits removed from the branch:\n{commits}",
                            review.branch, review.head.short(), review.target.short(), review.head.as_str(),
                        );
                        (LocalAction::Reset(review), detail)
                    }
                    Review::Replay(kind, commits) => {
                        let review = service.review_replay(&registration, kind, &commits, &expected, &cancel)?;
                        let ordered = review.commits.iter().map(ObjectId::short).collect::<Vec<_>>().join("\n");
                        let action = if kind == ReplayKind::Revert {
                            format!("Revert {} on {} ({}).", ordered, review.branch, review.head.short())
                        } else {
                            format!("Cherry-pick onto {} ({}).\n\nGit will apply these commits in order:\n{ordered}", review.branch, review.head.short())
                        };
                        (LocalAction::Replay(review), action)
                    }
                };
                Ok((LocalRequest { expected, action }, detail))
            })();
            (registration, result)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (registration, result) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                match result {
                    Ok((request, detail)) if shell.active == Some(registration.id) => {
                        shell.notice = None;
                        shell.show_local_confirmation(registration, request, detail, window, cx);
                    }
                    Ok(_) => {}
                    Err(message) => {
                        shell.notice = Some(message.into());
                        shell.refresh(window, cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

pub(super) struct MergeChoice {
    pub name: String,
    /// Commits the current branch has that the chosen one lacks, and the reverse.
    pub counts: Option<Result<(u64, u64), String>>,
    task: Option<(Task<()>, CancelToken)>,
}
