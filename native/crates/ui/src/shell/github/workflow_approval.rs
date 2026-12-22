use super::*;
use desktop_core::{GitHubCheckWatch, GitHubWorkflowApproval};

pub(super) struct Review {
    watch: GitHubCheckWatch,
    pull: GitHubPullRequest,
    candidates: Result<Vec<GitHubWorkflowApproval>, String>,
    selected: Option<usize>,
}

impl Shell {
    pub(super) fn workflow_approval_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let watch = self.visible_check_watch()?;
        let state = self.dialog.github.as_ref()?;
        let pull = &state.detail.as_ref()?.pull;
        if !pull
            .head
            .repository_id
            .is_some_and(|id| id != pull.base_repository_id)
        {
            return None;
        }
        let ready = state.task.is_none() && state.error.is_none() && self.activity().idle();
        let mut panel = div().flex().flex_col().gap_2().child(button(
            "list-fork-workflows",
            "Review fork workflows…",
            ready,
            colors,
            cx.listener(|shell, _, window, cx| shell.review_fork_workflow(false, window, cx)),
        ));
        if let Some(review) = state
            .workflow
            .as_ref()
            .filter(|review| review.watch == watch && &review.pull == pull)
        {
            match &review.candidates {
                Ok(rows) if rows.is_empty() => {
                    panel = panel.child(text!("No fork workflow is waiting for approval."))
                }
                Err(error) => {
                    panel = panel.child(status("fork-workflow-error", error.clone(), true, colors))
                }
                Ok(rows) => {
                    panel = panel.children(rows.iter().enumerate().map(|(index, run)| {
                        button(
                            ("select-fork-workflow", index),
                            format!("{} · run {} · attempt {}", run.name, run.run, run.attempt),
                            ready,
                            colors,
                            cx.listener(move |shell, _, _, cx| {
                                if let Some(review) = shell
                                    .dialog
                                    .github
                                    .as_mut()
                                    .and_then(|state| state.workflow.as_mut())
                                {
                                    review.selected = Some(index);
                                }
                                cx.notify();
                            }),
                        )
                    }));
                    if let Some(run) = review.selected.and_then(|index| rows.get(index)) {
                        panel = panel.child(text!(format!("Approve {} (run {}, attempt {}) at {} as {}? This allows the fork's workflow code to run on GitHub.", run.name, run.run, run.attempt, pull.head.tip.short(), watch.account.login)))
                            .child(button("approve-reviewed-fork-workflow", "Approve workflow run", ready, colors,
                                cx.listener(|shell, _, window, cx| shell.review_fork_workflow(true, window, cx))));
                    }
                }
            }
        }
        Some(panel.into_any_element())
    }

    fn review_fork_workflow(&mut self, approve: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(watch), Some(service), Some(access)) = (
            self.visible_check_watch(),
            self.services.github.clone(),
            self.services.repositories.as_ref(),
        ) else {
            return;
        };
        let Some(registration) = self.registration(watch.worktree).cloned() else {
            return;
        };
        let git = access.service.clone();
        let busy = self.activity().busy();
        let Some(state) = self
            .dialog
            .github
            .as_mut()
            .filter(|state| state.task.is_none() && state.error.is_none())
        else {
            return;
        };
        let Some(pull) = state.detail.as_ref().map(|detail| detail.pull.clone()) else {
            return;
        };
        if busy {
            return;
        }
        let run = state
            .workflow
            .as_ref()
            .filter(|review| review.watch == watch && review.pull == pull)
            .and_then(|review| review.candidates.as_ref().ok()?.get(review.selected?))
            .cloned();
        if approve && run.is_none() {
            return;
        }
        let token = CancelToken::default();
        let read = token.clone();
        state.workflow = None;
        state.task = Some(token.clone());
        let checked_watch = watch.clone();
        let checked_pull = pull.clone();
        let worker = cx.background_spawn(async move {
            if !git
                .github_assignment(&registration, &checked_watch.account.origin)?
                .is_some_and(|account| account.same_identity(&checked_watch.account))
            {
                return Err(
                    "The worktree's assigned account changed. Review workflows again.".into(),
                );
            }
            if let Some(run) = run.filter(|_| approve) {
                service.approve_fork_workflow(&checked_watch, &checked_pull, &run, &read)?;
                Ok(Vec::new())
            } else {
                service.pending_fork_workflows(&checked_watch, &checked_pull, &read)
            }
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if token.is_cancelled() || shell.visible_check_watch().as_ref() != Some(&watch) {
                    return;
                }
                let Some(state) = &mut shell.dialog.github else {
                    return;
                };
                state.task.take();
                if approve && result.is_ok() {
                    shell.notice = Some("GitHub accepted the workflow approval.".into());
                    shell.load_pull_requests(Some(watch.pull), window, cx);
                } else {
                    state.workflow = Some(Review {
                        watch,
                        pull,
                        candidates: result,
                        selected: None,
                    });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
