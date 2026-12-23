use super::*;
use desktop_core::{GitHubPublication, RemoteEdit, SyncKind};

pub(super) struct Form {
    private: bool,
    organization: bool,
    verified: Option<GitHubCloneTarget>,
}

impl Shell {
    pub(in crate::shell) fn open_github_publication(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self
            .dialog
            .github
            .as_ref()
            .filter(|state| state.task.is_none())
        else {
            return;
        };
        let Some(account) = self.github_account(state.account_origin()).cloned() else {
            return;
        };
        let Some(registration) = self.active.and_then(|id| self.registration(id)) else {
            return;
        };
        let name = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|state| state.worktree == registration.id)
            .and_then(|state| state.publication_name.clone())
            .unwrap_or_else(|| {
                registration
                    .path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default()
                    .to_owned()
            });
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        state.error = None;
        state.detail = None;
        state.browse_repositories = false;
        state.authoring = false;
        state.prune_review = None;
        state.issues = None;
        state.publication = Some(Form {
            private: true,
            organization: false,
            verified: None,
        });
        self.search
            .update(cx, |field, cx| field.set_value(name, window, cx));
        self.local_optional
            .update(cx, |field, cx| field.set_value(account.login, window, cx));
        cx.notify();
    }

    fn submit_github_publication(
        &mut self,
        reconnect: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = self
            .dialog
            .github
            .as_ref()
            .filter(|state| state.task.is_none() && state.sign_in.is_none())
        else {
            return;
        };
        let Some(account) = self.github_account(state.account_origin()).cloned() else {
            return;
        };
        let Some(form) = &state.publication else {
            return;
        };
        let draft = GitHubPublication {
            owner: if form.organization {
                self.local_optional.read(cx).value().trim().to_owned()
            } else {
                account.login.clone()
            },
            name: self.search.read(cx).value().trim().to_owned(),
            private: form.private,
            organization: form.organization,
        };
        let tutorial =
            self.settings.github_tutorial.as_ref().filter(|state| {
                Some(state.worktree) == self.active && state.completed_pull.is_none()
            });
        if let Some(tutorial) = tutorial {
            if tutorial.paused || !tutorial.owns(&account) || !draft.private || draft.organization {
                if let Some(state) = &mut self.dialog.github {
                    state.error = Some("Publish the practice repository privately under its assigned account while the tutorial is active.".into());
                }
                cx.notify();
                return;
            }
            if tutorial
                .destination
                .as_ref()
                .is_some_and(|repo| !repo.name.eq_ignore_ascii_case(&draft.name))
            {
                if let Some(state) = &mut self.dialog.github {
                    state.error = Some(
                        "Reconnect the existing practice repository under its saved name.".into(),
                    );
                }
                cx.notify();
                return;
            }
            if let Some(tutorial) = &mut self.settings.github_tutorial {
                tutorial.publication_name = Some(draft.name.clone());
            }
            self.queue_save(window, cx);
        }
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        state.error = None;
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let worker = cx.background_spawn(async move {
            service.publish_repository(&account, &draft, reconnect, &read)
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                if let Ok(target) = &result
                    && let Some(tutorial) = &mut shell.settings.github_tutorial
                    && Some(tutorial.worktree) == shell.active
                    && tutorial.account.as_ref().is_some_and(|account| {
                        account.origin == target.repository.origin
                            && account.login.eq_ignore_ascii_case(&target.repository.owner)
                    })
                    && target.private
                {
                    tutorial.destination = Some(target.repository.clone());
                    tutorial.address = Some(target.address.clone());
                    shell.queue_save(window, cx);
                }
                if let Some(state) = &mut shell.dialog.github
                    && let Some(form) = &mut state.publication
                {
                    state.task.take();
                    match result {
                        Ok(target) => form.verified = Some(target),
                        Err(error) => state.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn github_publication_view(
        &self,
        form: &Form,
        state: &PullRequests,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let ready = state.task.is_none() && self.activity().idle();
        if let Some(target) = &form.verified {
            let known = state
                .remotes
                .iter()
                .find(|(remote, _)| remote.repository == target.repository)
                .map(|(remote, _)| remote.name.clone());
            let address = target.address.clone();
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().id("github-published-target").child(text!(format!(
                    "{}/{} · {}",
                    target.repository.owner,
                    target.repository.name,
                    if target.private { "Private" } else { "Public" }
                ))))
                .child(button(
                    "connect-published-remote",
                    if known.is_some() {
                        "Review branch publication…"
                    } else {
                        "Review adding origin…"
                    },
                    ready
                        && self.session_task.is_none()
                        && !self.refresh_pending
                        && self.inspection().is_some(),
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        if let Some(name) = &known {
                            let has_upstream = shell
                                .inspection()
                                .is_some_and(|inspection| inspection.status.upstream.is_some());
                            shell.preview_sync(
                                if has_upstream {
                                    SyncKind::PushTo
                                } else {
                                    SyncKind::Push
                                },
                                Some(name.clone()),
                                window,
                                cx,
                            );
                        } else {
                            shell.preview_remote_edit(
                                RemoteEdit::Add {
                                    name: "origin".into(),
                                    peer: address.clone().into(),
                                },
                                window,
                                cx,
                            );
                        }
                    }),
                ))
                .into_any_element();
        }
        let edited = !self.search.read(cx).value().trim().is_empty()
            && (!form.organization || !self.local_optional.read(cx).value().trim().is_empty());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().id("github-publish-title").child(text!(format!(
                "Publish repository on {}",
                state.account_origin()
            ))))
            .child(div().child(text!("Repository name")))
            .child(
                crate::controls::field("GitHub repository name", colors).child(
                    crate::controls::text_input(&self.search, colors)
                        .aria_label("GitHub repository name"),
                ),
            )
            .child(button(
                "github-publish-owner-choice",
                if form.organization {
                    "Owner: organization"
                } else {
                    "Owner: personal account"
                },
                ready,
                colors,
                cx.listener(|shell, _, _, cx| {
                    if let Some(form) = shell
                        .dialog
                        .github
                        .as_mut()
                        .and_then(|state| state.publication.as_mut())
                    {
                        form.organization = !form.organization;
                    }
                    cx.notify();
                }),
            ))
            .when(form.organization, |panel| {
                panel.child(
                    crate::controls::field("GitHub organization login", colors).child(
                        crate::controls::text_input(&self.local_optional, colors)
                            .aria_label("GitHub organization login"),
                    ),
                )
            })
            .child(button(
                "github-publish-visibility",
                if form.private {
                    "Visibility: private"
                } else {
                    "Visibility: public"
                },
                ready,
                colors,
                cx.listener(|shell, _, _, cx| {
                    if let Some(form) = shell
                        .dialog
                        .github
                        .as_mut()
                        .and_then(|state| state.publication.as_mut())
                    {
                        form.private = !form.private;
                    }
                    cx.notify();
                }),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "github-create-repository",
                        if form.private {
                            "Create private repository"
                        } else {
                            "Create public repository"
                        },
                        ready && edited,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            shell.submit_github_publication(false, window, cx)
                        }),
                    ))
                    .child(button(
                        "github-connect-existing",
                        "Connect existing…",
                        ready && edited,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            shell.submit_github_publication(true, window, cx)
                        }),
                    )),
            )
            .into_any_element()
    }
}
