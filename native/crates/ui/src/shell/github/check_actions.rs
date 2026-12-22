use super::*;
use desktop_core::{GitHubCheck, GitHubCheckTarget, GitHubCheckWatch};

#[derive(Clone)]
pub(super) struct Review {
    watch: GitHubCheckWatch,
    tip: ObjectId,
    check: GitHubCheckTarget,
    name: String,
}

impl Shell {
    pub(super) fn visible_check_watch(&self) -> Option<GitHubCheckWatch> {
        let state = self.dialog.github.as_ref()?;
        let worktree = self.active?;
        let detail = state.detail.as_ref()?;
        let (remote, _) = state.remotes.get(state.selected)?;
        let account = self.github_account(&remote.repository.origin)?.clone();
        let service = self.services.github.as_ref()?;
        (detail.pull.open
            && service
                .accounts(&account.origin)
                .iter()
                .any(|row| row.id == account.id))
        .then(|| GitHubCheckWatch {
            worktree,
            repository: remote.repository.clone(),
            pull: detail.pull.number,
            account,
        })
    }

    pub(super) fn check_run_row(
        &self,
        row: usize,
        check: &GitHubCheck,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let review = self.visible_check_watch().and_then(|watch| {
            let detail = self.dialog.github.as_ref()?.detail.as_ref()?;
            let target = check.target.clone()?;
            matches!(
                check.status.as_str(),
                "failure" | "timed_out" | "startup_failure"
            )
            .then(|| Review {
                watch,
                tip: detail.pull.head.tip.clone(),
                check: target,
                name: check.name.clone(),
            })
        });
        div()
            .id(("github-check", row))
            .flex()
            .gap_2()
            .items_center()
            .child(text!(format!("{} · {}", check.name, check.status)))
            .when_some(review, |panel, review| {
                panel.child(button(
                    ("rerun-github-check", row),
                    "Rerun…",
                    self.activity().idle()
                        && self
                            .dialog
                            .github
                            .as_ref()
                            .is_some_and(|state| state.task.is_none() && state.error.is_none()),
                    colors,
                    cx.listener(move |shell, _, _, cx| {
                        if let Some(state) = &mut shell.dialog.github {
                            state.rerun = Some(review.clone());
                        }
                        cx.notify();
                    }),
                ))
            })
            .into_any_element()
    }

    pub(super) fn check_action_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let watch = self.visible_check_watch()?;
        let state = self.dialog.github.as_ref()?;
        let watching = self.settings.github_check_watches.contains(&watch);
        let ready = state.task.is_none();
        let panel = div().flex().flex_col().gap_2().child(button(
            "github-check-watch",
            if watching {
                "Stop failed-check notifications"
            } else {
                "Notify on failed checks"
            },
            ready,
            colors,
            cx.listener(move |shell, _, window, cx| {
                shell.toggle_check_notifications(watch.clone(), window, cx)
            }),
        ));
        let Some(review) = &state.rerun else {
            return Some(panel.into_any_element());
        };
        let confirm = button(
            "github-confirm-rerun",
            "Request rerun",
            ready && self.activity().idle(),
            colors,
            cx.listener(|shell, _, window, cx| shell.run_reviewed_check(window, cx)),
        );
        let cancel = button(
            "github-cancel-rerun",
            "Cancel",
            ready,
            colors,
            cx.listener(|shell, _, _, cx| {
                if let Some(state) = &mut shell.dialog.github {
                    state.rerun = None;
                }
                cx.notify();
            }),
        );
        let action = if review.check.actions {
            "Rerun the failed jobs in the workflow for"
        } else {
            "Rerequest the check suite for"
        };
        let message = format!(
            "{action} {} at {} using {}?",
            review.name,
            review.tip.short(),
            review.watch.account.login
        );
        Some(
            panel
                .child(div().id("github-check-rerun-review").child(text!(message)))
                .child(div().flex().gap_2().child(confirm).child(cancel))
                .into_any_element(),
        )
    }

    fn run_reviewed_check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activity().busy() {
            return;
        }
        let (Some(watch), Some(service), Some(access)) = (
            self.visible_check_watch(),
            self.services.github.clone(),
            &self.services.repositories,
        ) else {
            return;
        };
        let Some(registration) = self.registration(watch.worktree).cloned() else {
            return;
        };
        let git = access.service.clone();
        let Some(state) = self
            .dialog
            .github
            .as_mut()
            .filter(|state| state.task.is_none() && state.error.is_none())
        else {
            return;
        };
        let Some(review) = state.rerun.take().filter(|review| review.watch == watch) else {
            return;
        };
        let Some(detail) = state
            .detail
            .as_ref()
            .filter(|detail| detail.pull.head.tip == review.tip)
        else {
            return;
        };
        if !detail.checks.as_ref().is_ok_and(|checks| {
            checks
                .iter()
                .any(|row| row.failed() && row.target.as_ref() == Some(&review.check))
        }) {
            return;
        }
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let number = review.watch.pull;
        let task = cx.background_spawn(async move {
            let assigned = git.github_assignment(&registration, &watch.account.origin)?;
            if !assigned.is_some_and(|account| {
                account.id == watch.account.id && account.origin == watch.account.origin
            }) {
                return Err(
                    "The GitHub account assignment changed. Review the check again.".into(),
                );
            }
            service.rerun_check(&review.watch, &review.tip, &review.check, &read)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = task.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                let Some(state) = &mut shell.dialog.github else {
                    return;
                };
                state.task.take();
                match result {
                    Ok(()) => {
                        shell.notice = Some("GitHub accepted the check rerun.".into());
                        shell.load_pull_requests(Some(number), window, cx);
                    }
                    Err(error) => state.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }
}
