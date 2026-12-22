use super::*;
use desktop_core::{GitHubRepositoryInfo, RemoteEdit};

pub(super) struct Review {
    branch: Option<String>,
    result: Result<GitHubRepositoryInfo, String>,
}

impl Shell {
    pub(super) fn load_repository_info(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let branch = self
            .inspection()
            .and_then(|inspection| inspection.status.branch.clone());
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        if state.task.is_some() {
            return;
        }
        let repository = remote.repository.clone();
        let account = state.assignments.get(&repository.origin).cloned();
        let token = CancelToken::default();
        let read = token.clone();
        state.task = Some(token.clone());
        state.repository_info = None;
        let worker = cx.background_spawn(async move {
            let result =
                service.repository_info(&repository, branch.as_deref(), account.as_ref(), &read);
            Review { branch, result }
        });
        cx.spawn_in(window, async move |weak, cx| {
            let review = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if !token.is_cancelled()
                    && let Some(state) = &mut shell.dialog.github
                {
                    state.task.take();
                    state.repository_info = Some(review);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn repository_info_view(
        &self,
        review: &Review,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let mut view = div().flex().flex_col().gap_2().child(button(
            "close-github-repository-info",
            "Back to pull requests",
            true,
            colors,
            cx.listener(|shell, _, _, cx| {
                if let Some(state) = &mut shell.dialog.github {
                    state.repository_info = None;
                }
                cx.notify();
            }),
        ));
        let info = match &review.result {
            Ok(info) => info,
            Err(error) => {
                return view
                    .child(status("github-info-error", error.clone(), true, colors))
                    .into_any_element();
            }
        };
        view = view.child(text!(format!("Default branch: {}", info.default_branch)));
        if let Some(parent) = &info.parent {
            let address = parent.address.clone();
            view = view
                .child(text!(format!(
                    "Forked from {}/{}",
                    parent.repository.owner, parent.repository.name
                )))
                .child(button(
                    "add-fork-upstream",
                    "Review adding upstream…",
                    true,
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.preview_remote_edit(
                            RemoteEdit::Add {
                                name: "upstream".into(),
                                peer: address.clone().into(),
                            },
                            window,
                            cx,
                        );
                    }),
                ));
        }
        let branch = review.branch.as_deref().unwrap_or(&info.default_branch);
        view = view.child(text!(format!("Rulesets for {branch}")));
        match &info.rules {
            Ok(rules) if rules.is_empty() => view
                .child(text!(
                    "GitHub returned no active ruleset rules for this branch."
                ))
                .into_any_element(),
            Ok(rules) => view
                .children(rules.iter().map(|rule| div().child(text!(rule.clone()))))
                .into_any_element(),
            Err(error) => view
                .child(status(
                    "github-rules-unavailable",
                    error.clone(),
                    true,
                    colors,
                ))
                .into_any_element(),
        }
    }
}
