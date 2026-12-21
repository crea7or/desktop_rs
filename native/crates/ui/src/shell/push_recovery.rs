use super::*;
use desktop_core::{GitHubPage, GitHubRemote, PushPolicyKind, PushPolicyRejection};

pub(super) struct Recovery {
    worktree: RepositoryId,
    remote: GitHubRemote,
    policy: PushPolicyRejection,
    rules: Option<Result<Option<Vec<String>>, String>>,
    loading: bool,
}

impl Shell {
    pub(super) fn remember_push_rejection(
        &mut self,
        worktree: RepositoryId,
        policy: PushPolicyRejection,
    ) {
        self.push_recovery = self.services.github.as_ref().and_then(|service| {
            let remote = service.identify_remote(&policy.remote, &policy.address)?;
            Some(Recovery {
                worktree,
                remote,
                policy,
                rules: None,
                loading: false,
            })
        });
    }

    fn inspect_rejected_branch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self
            .push_recovery
            .as_mut()
            .filter(|review| Some(review.worktree) == self.active && !review.loading)
        else {
            return;
        };
        let (Some(github), Some(access)) = (
            self.services.github.clone(),
            self.services.repositories.as_ref(),
        ) else {
            return;
        };
        let Some(registration) = access
            .registrations
            .iter()
            .find(|row| row.id == review.worktree)
            .cloned()
        else {
            return;
        };
        let git = access.service.clone();
        let worktree = registration.id;
        let repository = review.remote.repository.clone();
        let branch = review.policy.branch.clone();
        let tip = review.policy.tip.clone();
        review.loading = true;
        let worker = cx.background_spawn(async move {
            let account = git.github_assignment(&registration, &repository.origin)?;
            github.classic_branch_protection(
                &repository,
                &branch,
                account.as_ref(),
                &CancelToken::default(),
            )
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if let Some(review) = shell
                    .push_recovery
                    .as_mut()
                    .filter(|review| review.worktree == worktree && review.policy.tip == tip)
                {
                    review.loading = false;
                    review.rules = Some(result);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn push_recovery_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let review = self
            .push_recovery
            .as_ref()
            .filter(|review| Some(review.worktree) == self.active && self.overlay.is_none())?;
        let enabled = self.local_task.is_none() && self.session_task.is_none();
        let tip = review.policy.tip.clone();
        let mut panel = div()
            .px_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(text!(format!(
                "Push blocked · {} / {} · {}",
                review.remote.repository.name,
                review.policy.branch,
                tip.short()
            )))
            .child(text!(review.policy.kind.message()))
            .child(button(
                "dismiss-push-recovery",
                "Dismiss push guidance",
                true,
                colors,
                cx.listener(|shell, _, _, cx| {
                    shell.push_recovery = None;
                    cx.notify();
                }),
            ));
        match review.policy.kind {
            PushPolicyKind::BranchProtection => {
                panel = panel.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button(
                            "inspect-push-protection",
                            if review.loading {
                                "Loading protection…"
                            } else {
                                "Inspect branch protection"
                            },
                            enabled && !review.loading,
                            colors,
                            cx.listener(|shell, _, window, cx| {
                                shell.inspect_rejected_branch(window, cx)
                            }),
                        ))
                        .child(button(
                            "create-push-recovery-branch",
                            "Start a branch from this commit…",
                            enabled,
                            colors,
                            cx.listener(move |shell, _, window, cx| {
                                shell.start_recovery_branch(&tip, window, cx)
                            }),
                        )),
                );
                if let Some(rules) = &review.rules {
                    panel = match rules {
                        Ok(Some(rows)) if !rows.is_empty() => panel.children(rows.iter().map(|row| div().child(text!(row.clone())))),
                        Ok(_) => panel.child(text!("GitHub returned no classic protection details. Check the repository's active rulesets.")),
                        Err(error) => panel.child(status("push-protection-detail-error", error.clone(), true, colors)),
                    };
                }
            }
            PushPolicyKind::PrivateEmail => {
                panel = panel.child(button(
                    "review-rejected-push-identity",
                    "Review commit identity…",
                    enabled,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_commit_identity(window, cx)),
                ))
            }
            PushPolicyKind::SecretScanning => {
                panel = panel.child(button(
                    "review-rejected-push-history",
                    "Inspect local History",
                    enabled,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.run(Command::History, window, cx)),
                ))
            }
            PushPolicyKind::WorkflowPermission | PushPolicyKind::SingleSignOn => {}
        }
        let remote = review.remote.repository.clone();
        let branch = review.policy.branch.clone();
        let page = if review.policy.kind == PushPolicyKind::BranchProtection {
            GitHubPage::Branch(&branch)
        } else {
            GitHubPage::Repository
        };
        if let Some(url) = self
            .services
            .github
            .as_ref()
            .and_then(|service| service.page(&remote, page))
        {
            panel = panel.child(button(
                "view-push-destination-on-github",
                "View destination on GitHub",
                enabled,
                colors,
                cx.listener(move |_, _, _, cx| cx.open_url(&url)),
            ));
        }
        Some(panel.into_any_element())
    }
}
