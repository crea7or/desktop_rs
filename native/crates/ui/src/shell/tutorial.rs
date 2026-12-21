use super::*;
use desktop_core::{
    CreateRepository, GitHubAccount, GitHubTutorial, IdentityPerson, Inspection, LocalAction,
    RemoteEdit, SyncKind,
};

const FEATURE: &str = "practice/readme";

pub(super) fn practice_push_token(
    git: &dyn RepositoryService,
    github: &dyn desktop_core::GitHubService,
    registration: &Registration,
    tutorial: &GitHubTutorial,
    remote: &str,
    expected: &desktop_core::Status,
    cancel: &CancelToken,
) -> Result<CancelToken, String> {
    if tutorial.paused
        || remote != "origin"
        || !expected.branch.as_deref().is_some_and(|name| {
            tutorial.base_branch.as_deref() == Some(name)
                || tutorial.feature_branch.as_deref() == Some(name)
        })
    {
        return Err(
            "Resume the tutorial and choose the reviewed practice branch and origin.".into(),
        );
    }
    if expected.branch.as_deref() == tutorial.base_branch.as_deref()
        && expected.head.as_ref().map(ObjectId::as_str) != tutorial.base_tip.as_deref()
    {
        return Err(
            "The starting branch no longer points to the reviewed initial practice commit.".into(),
        );
    }
    let (Some(account), Some(repository), Some(address)) =
        (&tutorial.account, &tutorial.destination, &tutorial.address)
    else {
        return Err(
            "Set up the assigned private GitHub practice repository before publishing.".into(),
        );
    };
    let assigned = git.github_assignment(registration, &account.origin)?;
    if !assigned.is_some_and(|account| tutorial.owns(&account)) {
        return Err("The practice repository's assigned GitHub account changed.".into());
    }
    let remotes = git.collaboration_remotes(registration, cancel)?;
    if !remotes
        .remotes
        .iter()
        .any(|record| record.name == remote && record.fetch_urls.as_slice() == [address.as_str()])
    {
        return Err(
            "The practice remote changed. Reconnect the private repository before pushing.".into(),
        );
    }
    // Reconnect verifies the repository still belongs to the practice account and is private.
    let review = desktop_core::GitHubPublication {
        owner: repository.owner.clone(),
        name: repository.name.clone(),
        private: true,
        organization: false,
    };
    let verified = github.publish_repository(account, &review, true, cancel)?;
    if &verified.repository != repository || &verified.address != address {
        return Err(
            "The private practice repository moved. Review the destination in GitHub.".into(),
        );
    }
    let credential = github.git_credential(repository, account, cancel)?;
    Ok(cancel
        .clone()
        .with_pinned_credential(address.clone(), credential))
}

impl Shell {
    pub(super) fn open_tutorial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.github.is_none() || self.local_task.is_some() {
            return;
        }
        self.open(Overlay::GitHubTutorial, window, cx);
    }

    fn create_tutorial_worktree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self
            .services
            .repositories
            .as_ref()
            .map(|access| access.service.clone())
        else {
            return;
        };
        if self.settings.github_tutorial.is_some() || self.local_task.is_some() {
            return;
        }
        let path = std::path::PathBuf::from(self.search.read(cx).value().trim());
        if !path.is_absolute() {
            self.notice = Some("Enter an absolute path to a new practice folder.".into());
            cx.notify();
            return;
        }
        let create = CreateRepository {
            path,
            branch: "main".into(),
            existing_folder: false,
            readme: true,
            ignore_rules: String::new(),
            license: None,
        };
        let worker =
            cx.background_spawn(
                async move { repository.create_local(create, &CancelToken::default()) },
            );
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                match result {
                    Ok(row) => {
                        let id = row.id;
                        shell.settings.github_tutorial = Some(GitHubTutorial::new(id));
                        shell.remember_registration(row);
                        shell.dismiss(window, cx);
                        shell.load(id, window, cx);
                        shell.queue_save(window, cx);
                        shell.notice = Some(
                            "Practice repository created. Open GitHub tutorial to continue.".into(),
                        );
                    }
                    Err(message) => shell.notice = Some(message.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn observe_tutorial(
        &mut self,
        inspection: &Inspection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.settings.github_tutorial.as_mut().filter(|state| {
            Some(state.worktree) == self.active && !state.paused && state.completed_pull.is_none()
        }) else {
            return;
        };
        let Some(email) = &state.commit_email else {
            return;
        };
        let status = &inspection.status;
        let mut changed = false;
        if state.base_tip.is_none()
            && status.branch.as_deref() == Some("main")
            && let Some(commit) = inspection.history.commits.first().filter(|commit| {
                commit.parents.is_empty() && commit.author_email.eq_ignore_ascii_case(email)
            })
            && status.head.as_ref() == Some(&commit.id)
        {
            state.base_tip = Some(commit.id.as_str().into());
            state.base_branch = Some("main".into());
            changed = true;
        }
        if state.feature_branch.is_none()
            && state.base_tip.is_some()
            && status.branch.as_deref() == Some(FEATURE)
        {
            state.feature_branch = Some(FEATURE.into());
            changed = true;
        }
        if status.branch.as_deref() == state.feature_branch.as_deref()
            && state.feature_branch.is_some()
            && !state.edited_readme
            && status
                .changes
                .iter()
                .any(|change| change.path.bytes() == b"README.md")
        {
            state.edited_readme = true;
            changed = true;
        }
        if changed {
            self.queue_save(window, cx);
        }
    }

    pub(super) fn review_assigned_commit_identity(
        &mut self,
        account: GitHubAccount,
        tutorial: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(github) = self.services.github.clone() else {
            return;
        };
        let active = self.active;
        let overlay = if tutorial {
            Overlay::GitHubTutorial
        } else {
            Overlay::PullRequests
        };
        if self.local_task.is_some()
            || active.is_none()
            || self.overlay != Some(overlay)
            || (tutorial
                && !self
                    .settings
                    .github_tutorial
                    .as_ref()
                    .is_some_and(|state| state.owns(&account) && active == Some(state.worktree)))
        {
            return;
        }
        let reviewed_account = account.clone();
        let worker = cx.background_spawn(async move {
            github.verified_commit_identity(&account, &CancelToken::default())
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.overlay != Some(overlay) || shell.active != active {
                    return;
                }
                match result {
                    Ok(IdentityPerson { name, email }) => {
                        let detail = format!("Use {name} <{email}> for commits in this worktree while it is assigned to {} on {}?", reviewed_account.login, reviewed_account.origin);
                        let reviewed = email.clone();
                        shell.confirm_local(
                            LocalAction::SetCommitIdentity(desktop_core::CommitIdentity::AssignedGitHub {
                                account: reviewed_account, person: IdentityPerson { name, email },
                            }),
                            detail,
                            window,
                            cx,
                        );
                        if tutorial && shell.overlay == Some(Overlay::ConfirmLocal)
                            && let Some(id) = shell.active
                        {
                            shell.tutorial_identity_review = Some((id, reviewed));
                        }
                    }
                    Err(message) => shell.notice = Some(message.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn tutorial_branch(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inspection) = self.inspection() else {
            return;
        };
        let Some(head) = &inspection.status.head else {
            return;
        };
        let reference = format!("refs/heads/{name}");
        let action = inspection
            .refs
            .iter()
            .find(|reference_row| reference_row.name == reference)
            .map_or_else(
                || LocalAction::CreateBranch {
                    name: name.into(),
                    start: head.clone(),
                },
                |reference| LocalAction::SwitchBranch {
                    branch: reference.clone(),
                    carry_changes: false,
                },
            );
        self.confirm_local(
            action,
            format!("Review practice branch {name}."),
            window,
            cx,
        );
    }

    fn complete_tutorial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(git) = self
            .services
            .repositories
            .as_ref()
            .map(|access| access.service.clone())
        else {
            return;
        };
        let Some(state) = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|state| !state.paused && Some(state.worktree) == self.active)
            .cloned()
        else {
            return;
        };
        let (Some(repository), Some(account), Some(base), Some(feature), Some(inspection)) = (
            state.destination,
            state.account,
            state.base_branch,
            state.feature_branch,
            self.inspection(),
        ) else {
            return;
        };
        let number = self
            .search
            .read(cx)
            .value()
            .trim()
            .trim_start_matches('#')
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0);
        let Some(number) = number else {
            self.notice =
                Some("Enter the number of the pull request from your practice repository.".into());
            cx.notify();
            return;
        };
        let Some(tip) = inspection
            .refs
            .iter()
            .find(|row| row.name == format!("refs/heads/{feature}"))
            .map(|row| row.object.clone())
        else {
            return;
        };
        let Some(registration) = self.registration(state.worktree).cloned() else {
            return;
        };
        let worker = cx.background_spawn(async move {
            if !git.github_assignment(&registration, &account.origin)?.is_some_and(|assigned| assigned.origin == account.origin && assigned.id == account.id) {
                return Err("The practice account assignment changed. Resume with the assigned account.".into());
            }
            let detail = service.pull_details(&repository, number, Some(&account), &CancelToken::default())?;
            let pull = &detail.pull;
            let valid = pull.open && pull.author.eq_ignore_ascii_case(&account.login) && pull.head.repository_id == Some(pull.base_repository_id)
                && pull.head.branch == feature && pull.base == base && pull.head.tip == tip
                && detail.files.iter().any(|(path, _)| path == "README.md");
            if !valid { return Err("This pull request does not match the assigned account, practice branches, reviewed tip and README change.".into()); }
            Ok::<_, String>(number)
        });
        self.local_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let result = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                shell.local_task.take();
                if shell.overlay != Some(Overlay::GitHubTutorial) {
                    return;
                }
                match result {
                    Ok(number) => {
                        if let Some(state) = &mut shell.settings.github_tutorial {
                            state.completed_pull = Some(number);
                        }
                        shell.queue_save(window, cx);
                    }
                    Err(error) => shell.notice = Some(error.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn tutorial_view(&self, colors: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let ready = self.local_task.is_none() && self.session_task.is_none();
        let mut panel = div().flex().flex_col().gap_3();
        let Some(tutorial) = &self.settings.github_tutorial else {
            return panel.child(text!("Create a separate practice repository in a new folder. You'll use it to make a commit, publish a branch, and open a pull request.")).child(crate::controls::field("New practice repository folder", colors).child(Input::new(&self.search).aria_label("New practice repository folder")))
                .child(button("create-tutorial-worktree", "Create practice repository", ready, colors,
                    cx.listener(|shell, _, window, cx| shell.create_tutorial_worktree(window, cx))))
                .into_any_element();
        };
        if let Some(number) = tutorial.completed_pull {
            return panel
                .child(text!(format!(
                    "Tutorial complete. Practice pull request #{number} was verified."
                )))
                .into_any_element();
        }
        if tutorial.paused {
            return panel.child(text!("Your tutorial is paused. Your practice repository and assigned account are saved."))
                .child(button("resume-github-tutorial", "Resume tutorial", ready, colors, cx.listener(|shell, _, window, cx| {
                    if let Some(state) = &mut shell.settings.github_tutorial { state.paused = false; }
                    shell.queue_save(window, cx);
                    cx.notify();
                }))).into_any_element();
        }
        panel = panel.child(button(
            "pause-github-tutorial",
            "Pause tutorial",
            ready,
            colors,
            cx.listener(|shell, _, window, cx| {
                if let Some(state) = &mut shell.settings.github_tutorial {
                    state.paused = true;
                }
                shell.queue_save(window, cx);
                cx.notify();
            }),
        ));
        if self.active != Some(tutorial.worktree) || self.inspection().is_none() {
            let id = tutorial.worktree;
            return panel
                .child(button(
                    "open-practice-worktree",
                    "Open practice repository",
                    ready && self.registration(id).is_some(),
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.dismiss(window, cx);
                        shell.load(id, window, cx);
                    }),
                ))
                .into_any_element();
        }
        let Some(account) = tutorial.account.clone() else {
            return panel.child(text!("Sign in and select the GitHub account that will own the private practice repository."))
                .child(button("bind-tutorial-account", "Choose GitHub account…", ready, colors,
                    cx.listener(|shell, _, window, cx| shell.open_pull_requests(window, cx))))
                .into_any_element();
        };
        panel = panel.child(div().id("tutorial-account").child(text!(format!(
            "Practice account: {} on {}",
            account.login, account.origin
        ))));
        if !self.services.github.as_ref().is_some_and(|service| {
            service
                .accounts(&account.origin)
                .iter()
                .any(|row| row.same_identity(&account))
        }) {
            return panel
                .child(button(
                    "tutorial-reconnect-account",
                    "Reconnect the assigned GitHub account…",
                    ready,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.open_pull_requests(window, cx)),
                ))
                .into_any_element();
        }
        if tutorial.commit_email.is_none() {
            return panel
                .child(button(
                    "tutorial-commit-identity",
                    "Review managed commit identity…",
                    ready,
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.review_assigned_commit_identity(account.clone(), true, window, cx)
                    }),
                ))
                .into_any_element();
        }
        let inspection = self.inspection().expect("Practice worktree is open");
        if tutorial.base_tip.is_none() {
            return panel
                .child(text!("Commit the initial README on main in Changes."))
                .child(button(
                    "tutorial-open-first-changes",
                    "Open Changes",
                    ready,
                    colors,
                    cx.listener(|shell, _, window, cx| {
                        shell.dismiss(window, cx);
                        shell.run(Command::Changes, window, cx);
                    }),
                ))
                .into_any_element();
        }
        if tutorial.destination.is_none() {
            return panel.child(text!("Create or reconnect the private GitHub repository owned by your practice account."))
                .child(button("tutorial-open-publication", "Open GitHub repository setup…", ready, colors,
                    cx.listener(|shell, _, window, cx| shell.open_pull_requests(window, cx))))
                .into_any_element();
        }
        if let Some(address) = tutorial.address.clone() {
            panel = panel.child(button(
                "tutorial-connect-origin",
                "Review adding origin…",
                ready,
                colors,
                cx.listener(move |shell, _, window, cx| {
                    shell.preview_remote_edit(
                        RemoteEdit::Add {
                            name: "origin".into(),
                            peer: address.clone().into(),
                        },
                        window,
                        cx,
                    )
                }),
            ));
        }
        let base = tutorial.base_branch.as_deref().unwrap_or("main");
        let base_ref = format!("refs/remotes/origin/{base}");
        let base_ready = inspection.refs.iter().any(|row| {
            row.name == base_ref && Some(row.object.as_str()) == tutorial.base_tip.as_deref()
        });
        if !base_ready {
            let base = base.to_owned();
            return panel
                .child(text!("Push the initial practice commit to origin."))
                .child(button(
                    "tutorial-switch-base",
                    "Open main branch…",
                    ready && inspection.status.branch.as_deref() != Some(&base),
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.tutorial_branch(&base, window, cx)
                    }),
                ))
                .child(button(
                    "tutorial-push-base",
                    "Review push to origin…",
                    ready && inspection.status.branch.as_deref() == tutorial.base_branch.as_deref(),
                    colors,
                    cx.listener(|shell, _, window, cx| {
                        shell.dismiss(window, cx);
                        shell.preview_sync(SyncKind::Push, Some("origin".into()), window, cx);
                    }),
                ))
                .into_any_element();
        }
        if tutorial.feature_branch.is_none() {
            let exists = inspection
                .refs
                .iter()
                .any(|row| row.name == format!("refs/heads/{FEATURE}"));
            return panel
                .child(text!(
                    "Create and switch to a practice branch before editing the README."
                ))
                .child(button(
                    "tutorial-feature-branch",
                    if exists {
                        "Switch to practice branch…"
                    } else {
                        "Create practice branch…"
                    },
                    ready,
                    colors,
                    cx.listener(|shell, _, window, cx| shell.tutorial_branch(FEATURE, window, cx)),
                ))
                .into_any_element();
        }
        let feature = tutorial.feature_branch.as_deref().unwrap_or(FEATURE);
        if inspection.status.branch.as_deref() != Some(feature) {
            let feature = feature.to_owned();
            return panel
                .child(button(
                    "tutorial-return-feature",
                    "Return to practice branch…",
                    ready,
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.tutorial_branch(&feature, window, cx)
                    }),
                ))
                .into_any_element();
        }
        if inspection.status.head.as_ref().map(ObjectId::as_str) == tutorial.base_tip.as_deref()
            || !inspection.status.changes.is_empty()
        {
            return panel
                .child(text!(
                    "Edit README.md in your editor and commit the change in Changes."
                ))
                .child(button(
                    "tutorial-open-edit-changes",
                    "Open Changes",
                    ready,
                    colors,
                    cx.listener(|shell, _, window, cx| {
                        shell.dismiss(window, cx);
                        shell.run(Command::Changes, window, cx);
                    }),
                ))
                .into_any_element();
        }
        let feature_ref = format!("refs/remotes/origin/{feature}");
        let published = inspection.refs.iter().any(|row| {
            row.name == feature_ref && Some(&row.object) == inspection.status.head.as_ref()
        });
        if !published {
            return panel
                .child(text!(
                    "Publish the practice branch using the assigned account."
                ))
                .child(button(
                    "tutorial-push-feature",
                    "Review practice branch push…",
                    ready,
                    colors,
                    cx.listener(|shell, _, window, cx| {
                        shell.dismiss(window, cx);
                        shell.preview_sync(SyncKind::Push, Some("origin".into()), window, cx);
                    }),
                ))
                .into_any_element();
        }
        panel.child(text!("Open a pull request from your practice branch into main. Return here and enter its number to finish."))
            .child(button("tutorial-open-pr-view", "Open pull requests", ready, colors,
                cx.listener(|shell, _, window, cx| shell.open_pull_requests(window, cx))))
            .child(crate::controls::field("Practice pull request number", colors).child(Input::new(&self.search).aria_label("Practice pull request number")))
            .child(button("tutorial-finish", "Verify and finish tutorial", ready, colors,
                cx.listener(|shell, _, window, cx| shell.complete_tutorial(window, cx)))).into_any_element()
    }
}
