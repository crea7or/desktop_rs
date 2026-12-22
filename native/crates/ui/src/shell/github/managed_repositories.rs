use super::*;

#[derive(Clone)]
struct Row {
    registration: Registration,
    assigned: Option<GitHubAccount>,
}

pub(super) struct Review {
    account: GitHubAccount,
    rows: Vec<Row>,
    unavailable: usize,
}

fn matches_host(
    git: &dyn RepositoryService,
    github: &dyn GitHubService,
    row: &Registration,
    origin: &str,
    cancel: &CancelToken,
) -> Result<bool, String> {
    Ok(git
        .collaboration_remotes(row, cancel)?
        .remotes
        .iter()
        .any(|remote| {
            let [address] = remote.fetch_urls.as_slice() else {
                return false;
            };
            github
                .identify_remote(&remote.name, address)
                .is_some_and(|remote| remote.repository.origin == origin)
        }))
}

impl Shell {
    pub(super) fn manage_account_repositories(
        &mut self,
        account: GitHubAccount,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let git = access.service.clone();
        let mut registrations = access.registrations.clone();
        registrations.sort_by(|left, right| left.path.cmp(&right.path));
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if state.task.is_some() {
            return;
        }
        state.repository_info = None;
        let token = CancelToken::default();
        let read = token.clone();
        state.task = Some(token.clone());
        let worker =
            cx.background_spawn(async move {
                let mut review = Review {
                    account,
                    rows: Vec::new(),
                    unavailable: 0,
                };
                let mut seen = HashSet::new();
                for registration in registrations {
                    if read.is_cancelled() {
                        break;
                    }
                    match matches_host(
                        git.as_ref(),
                        service.as_ref(),
                        &registration,
                        &review.account.origin,
                        &read,
                    ) {
                        Ok(true) => {
                            match git.github_assignment(&registration, &review.account.origin) {
                                Ok(assigned) => {
                                    if registration.location.as_ref().is_none_or(|location| {
                                        seen.insert(location.common_identity)
                                    }) {
                                        review.rows.push(Row {
                                            registration,
                                            assigned,
                                        });
                                    }
                                }
                                Err(_) => review.unavailable += 1,
                            }
                        }
                        Ok(false) => {}
                        Err(_) => review.unavailable += 1,
                    }
                }
                review
            });
        cx.spawn_in(window, async move |weak, cx| {
            let review = worker.await;
            let _ = weak.update_in(cx, |shell, _, cx| {
                if !token.is_cancelled()
                    && let Some(state) = &mut shell.dialog.github
                {
                    state.task.take();
                    state.managed_repositories = Some(review);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn change_managed_assignment(
        &mut self,
        account: GitHubAccount,
        row: Row,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(access) = &self.services.repositories else {
            return;
        };
        let git = access.service.clone();
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let mut group = access.registrations.iter().filter(|known| {
            known.id == row.registration.id
                || known
                    .location
                    .as_ref()
                    .zip(row.registration.location.as_ref())
                    .is_some_and(|(left, right)| left.common_identity == right.common_identity)
        });
        let tutorial = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|tutorial| tutorial.completed_pull.is_none());
        if group.any(|known| tutorial.is_some_and(|tutorial| tutorial.worktree == known.id)) {
            self.notice =
                Some("Manage the account for this practice repository in the tutorial.".into());
            cx.notify();
            return;
        }
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if state.task.is_some() {
            return;
        }
        let token = CancelToken::default();
        let read = token.clone();
        state.task = Some(token.clone());
        let reviewed = row.clone();
        let checked = account.clone();
        let worker = cx.background_spawn(async move {
            matches_host(
                git.as_ref(),
                service.as_ref(),
                &reviewed.registration,
                &checked.origin,
                &read,
            )
        });
        cx.spawn_in(window, async move |weak, cx| {
            let matching = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                if token.is_cancelled() {
                    return;
                }
                let Some(state) = &mut shell.dialog.github else {
                    return;
                };
                state.task.take();
                let result = (|| {
                    if !matching? {
                        return Err("The repository's GitHub origin changed.".to_owned());
                    }
                    let fresh = shell
                        .services
                        .repositories
                        .as_ref()
                        .ok_or("Repository access is unavailable.")?
                        .service
                        .clone();
                    let current = fresh.github_assignment(&row.registration, &account.origin)?;
                    if current.as_ref().map(|value| value.id)
                        != row.assigned.as_ref().map(|value| value.id)
                        || current
                            .as_ref()
                            .is_some_and(|value| !value.same_identity(&account))
                        || !shell.services.github.as_ref().is_some_and(|github| {
                            github
                                .accounts(&account.origin)
                                .iter()
                                .any(|value| value.same_identity(&account))
                        })
                    {
                        return Err(
                            "The account or assignment changed. Review the repository again."
                                .into(),
                        );
                    }
                    fresh
                        .assign_github_account(
                            &row.registration,
                            &account.origin,
                            current.is_none().then_some(&account),
                        )
                        .map_err(String::from)
                })();
                if let Err(error) = result {
                    shell.notice = Some(error.into());
                    cx.notify();
                    return;
                }
                shell.suppress_check_notifications(&account, Some(row.registration.id), cx);
                shell.open_pull_requests(window, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn managed_repositories_view(
        &self,
        review: &Review,
        loading: bool,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(text!(format!(
                "Repositories for {} on {}",
                review.account.login, review.account.origin
            )))
            .child(button(
                "close-managed-repositories",
                "Back to pull requests",
                !loading,
                colors,
                cx.listener(|shell, _, _, cx| {
                    if let Some(state) = &mut shell.dialog.github {
                        state.managed_repositories = None;
                    }
                    cx.notify();
                }),
            ))
            .when(review.unavailable > 0, |view| {
                view.child(text!(format!(
                    "{} registered worktrees could not be checked.",
                    review.unavailable
                )))
            })
            .when(review.rows.is_empty(), |view| {
                view.child(text!("No registered repositories match this origin."))
            })
            .children(review.rows.iter().cloned().map(|row| {
                let account = review.account.clone();
                let label = row
                    .assigned
                    .as_ref()
                    .map_or("Unassigned", |assigned| assigned.login.as_str());
                let action = if row.assigned.is_some() {
                    "Unassign this account"
                } else {
                    "Assign this account"
                };
                let enabled = !loading
                    && row
                        .assigned
                        .as_ref()
                        .is_none_or(|value| value.same_identity(&account));
                let id = row.registration.id.0 as usize;
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(text!(row.registration.path.display().to_string()))
                    .child(text!(label.to_owned()))
                    .child(button(
                        ("manage-github-repository", id),
                        action,
                        enabled,
                        colors,
                        cx.listener(move |shell, _, window, cx| {
                            shell.change_managed_assignment(
                                account.clone(),
                                row.clone(),
                                window,
                                cx,
                            )
                        }),
                    ))
            }))
            .into_any_element()
    }
}
