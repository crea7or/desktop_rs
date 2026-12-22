use super::*;
use desktop_core::{
    GitHubAccount, GitHubCloneTarget, GitHubComparison, GitHubIssue, GitHubLink, GitHubPage,
    GitHubPullDetails, GitHubPullRequest, GitHubRemote, GitHubService, GitHubSignIn, LocalAction,
    PullCheckout,
};
use gpui_component::StyledExt;
mod check_actions;
mod managed_repositories;
mod people;
mod publication;
mod repository_info;
mod workflow_approval;

pub(super) struct PullContext {
    pub worktree: RepositoryId,
    pub repository: desktop_core::GitHubRepository,
    pub heads: Vec<(ObjectId, u64)>,
}

#[derive(Default)]
pub(super) struct PullRequests {
    remotes: Vec<(GitHubRemote, Option<String>)>,
    selected: usize,
    list: Vec<GitHubPullRequest>,
    detail: Option<GitHubPullDetails>,
    requested_pull: Option<u64>,
    authoring: bool,
    comparison: Option<GitHubComparison>,
    local_preview: bool,
    error: Option<String>,
    task: Option<CancelToken>,
    last_refresh: Option<std::time::Instant>,
    sign_in: Option<(Arc<dyn GitHubService>, GitHubSignIn)>,
    assignments: HashMap<String, GitHubAccount>,
    link: Option<GitHubLink>,
    browse_repositories: bool,
    cloneable: Vec<GitHubCloneTarget>,
    prune_review: Option<Result<Vec<desktop_core::GitHubPruneCandidate>, String>>,
    publication: Option<publication::Form>,
    issues: Option<Vec<GitHubIssue>>,
    rerun: Option<check_actions::Review>,
    workflow: Option<workflow_approval::Review>,
    account_host: Option<String>,
    repository_info: Option<repository_info::Review>,
    managed_repositories: Option<managed_repositories::Review>,
    contributors: Option<Vec<desktop_core::GitHubContributor>>,
    pick_coauthors: bool,
    /// The pull request preview shows its commits instead of its changed files.
    preview_commits: bool,
    avatars: HashMap<String, Option<Arc<gpui::RenderImage>>>,
    avatar_reads: CancelToken,
    /// CI status per open pull request number, read after the list loads.
    ci: HashMap<u64, Option<desktop_core::CheckSummary>>,
    ci_reads: CancelToken,
}

impl PullRequests {
    pub(super) fn has_selected_remote(&self) -> bool {
        self.remotes.get(self.selected).is_some()
    }
}

impl PullRequests {
    fn clear_avatars(&mut self) {
        self.avatar_reads.cancel();
        self.avatar_reads = CancelToken::default();
        self.avatars.clear();
    }
    pub(super) fn account_origin(&self) -> &str {
        self.remotes.get(self.selected).map_or_else(
            || self.account_host.as_deref().unwrap_or("https://github.com"),
            |(remote, _)| remote.repository.origin.as_str(),
        )
    }
}

impl Drop for PullRequests {
    fn drop(&mut self) {
        self.avatar_reads.cancel();
        self.ci_reads.cancel();
        if let Some(task) = &self.task {
            task.cancel();
        }
        if let Some((service, sign_in)) = &self.sign_in {
            service.cancel_sign_in(sign_in.id);
        }
    }
}

impl Shell {
    pub(super) fn schedule_github_prune_review(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inspection) = self.inspection() else {
            return;
        };
        if !self.activity().accepts_writes() || inspection.operation.is_some() {
            return;
        }
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(common_identity) = registration
            .location
            .as_ref()
            .map(|location| location.common_identity)
        else {
            return;
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        if self
            .settings
            .github_prune_reports
            .iter()
            .any(|report| report.common_identity == common_identity && !report.due(now))
            || self
                .next_github_prune
                .is_some_and(|(id, next)| id == registration.id && next > std::time::Instant::now())
        {
            return;
        }
        let (Some(github), Some(access)) = (&self.services.github, &self.services.repositories)
        else {
            return;
        };
        self.next_github_prune = Some((
            registration.id,
            std::time::Instant::now() + std::time::Duration::from_secs(4 * 60 * 60),
        ));
        let git = access.service.clone();
        let github = github.clone();
        let worker = cx.background_spawn(async move {
            let cancel = CancelToken::default();
            let inventory = git.collaboration_remotes(&registration, &cancel).ok()?;
            let preferred = inventory
                .upstream
                .as_deref()
                .and_then(|value| value.split_once('/'))
                .map_or("origin", |(name, _)| name);
            let mut remotes = inventory
                .remotes
                .iter()
                .filter_map(|entry| {
                    let [address] = entry.fetch_urls.as_slice() else {
                        return None;
                    };
                    github.identify_remote(&entry.name, address)
                })
                .collect::<Vec<_>>();
            remotes.sort_by_key(|remote| (remote.name != preferred, remote.name.clone()));
            let candidates = git
                .github_prune_candidates(&registration, remotes.first()?, &cancel)
                .ok()?
                .len();
            Some(desktop_core::GitHubPruneReport {
                common_identity,
                checked_unix: now,
                candidates,
            })
        });
        cx.spawn_in(window, async move |weak, cx| {
            let Some(report) = worker.await else {
                return;
            };
            let _ = weak.update_in(cx, |shell, window, cx| {
                let reports = &mut shell.settings.github_prune_reports;
                reports.retain(|row| row.common_identity != report.common_identity);
                if reports.len() >= 256 {
                    reports.remove(0);
                }
                reports.push(report);
                shell.queue_save(window, cx);
            });
        })
        .detach();
    }

    fn show_github_issues(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = &self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let repository = remote.repository.clone();
        let account = self.github_account(&repository.origin).cloned();
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        state.error = None;
        state.issues = Some(Vec::new());
        state.prune_review = None;
        state.publication = None;
        self.search
            .update(cx, |input, cx| input.set_value("", window, cx));
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let worker = cx.background_spawn(async move {
            service.list_issues(&repository, account.as_ref(), &read)
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                if let Some(state) = &mut shell.dialog.github {
                    state.task.take();
                    match result {
                        Ok(issues) => state.issues = Some(issues),
                        Err(error) => state.error = Some(error),
                    }
                    shell.request_github_avatars(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn review_github_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(access) = &self.services.repositories else {
            return;
        };
        let git = access.service.clone();
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let remote = remote.clone();
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        state.prune_review = None;
        let read = cancel.clone();
        let worker = cx.background_spawn(async move {
            git.github_prune_candidates(&registration, &remote, &read)
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, _, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                if let Some(state) = &mut shell.dialog.github {
                    state.task.take();
                    state.prune_review = Some(result.map_err(String::from));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn route_github_link(
        &mut self,
        link: GitHubLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(service), Some(access)) = (&self.services.github, &self.services.repositories)
        else {
            self.report_open_error("GitHub services are unavailable on this host.".into(), cx);
            return;
        };
        let (service, git) = (service.clone(), access.service.clone());
        let mut registrations = access.registrations.clone();
        let active = self.active;
        registrations.sort_by_key(|row| Some(row.id) != active);
        let expected = link.repository.clone();
        self.github_link_search = Some(link.clone());
        let worker = cx.background_spawn(async move {
            let cancel = CancelToken::default();
            let mut matched = None;
            for registration in registrations {
                let Ok(config) = git.collaboration_remotes(&registration, &cancel) else { continue; };
                if config.remotes.into_iter().any(|remote| {
                    let [address] = remote.fetch_urls.as_slice() else { return false; };
                    service.identify_remote(&remote.name, address).is_some_and(|remote| remote.repository == expected)
                }) {
                    if Some(registration.id) == active { return Ok(registration.id); }
                    if matched.replace(registration.id).is_some() {
                        return Err("More than one worktree matches this GitHub link. Select the worktree and try again.");
                    }
                }
            }
            matched.ok_or("This GitHub link does not match a registered worktree. Open its local folder and try again.")
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                shell.github_link_search.take();
                if shell.quitting { return; }
                if !shell.activity().navigable() || shell.active != active {
                    shell.notice = Some("The active worktree changed while routing a GitHub link. Open the link again when ready.".into());
                    cx.notify();
                    return;
                }
                match result {
                    Ok(id) if shell.active == Some(id) && shell.inspection().is_some() => shell.open_github_link(link, window, cx),
                    Ok(id) => {
                        shell.pending_github_link = Some((id, link));
                        shell.load(id, window, cx);
                    }
                    Err(error) => shell.report_open_error(error.into(), cx),
                }
            });
        }).detach();
    }

    pub(super) fn finish_github_link(
        &mut self,
        repository: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((id, link)) = self.pending_github_link.take() else {
            return;
        };
        if id != repository || self.active != Some(id) {
            return;
        }
        if self.inspection().is_some() && self.overlay.is_none() && !self.quitting {
            self.open_github_link(link, window, cx);
        } else if self.inspection().is_none() {
            self.notice = Some("The worktree for this GitHub link could not be opened.".into());
        }
    }

    pub(super) fn refresh_visible_github(
        &mut self,
        resume: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.dialog.github.as_ref().filter(|state| {
            !state.authoring
                && !state.browse_repositories
                && state.issues.is_none()
                && state.prune_review.is_none()
                && state.repository_info.is_none()
                && state.managed_repositories.is_none()
                && state.contributors.is_none()
                && state.workflow.is_none()
                && state.rerun.is_none()
                && state.publication.is_none()
                && state.sign_in.is_none()
                && state.task.is_none()
        }) else {
            return;
        };
        if self.overlay != Some(Overlay::PullRequests)
            || state.remotes.is_empty()
            || (!resume
                && state
                    .last_refresh
                    .is_some_and(|time| time.elapsed() < std::time::Duration::from_secs(30)))
        {
            return;
        }
        self.load_pull_requests(state.requested_pull, window, cx);
    }

    fn github_account(&self, origin: &str) -> Option<&GitHubAccount> {
        self.dialog.github.as_ref()?.assignments.get(origin)
    }

    fn set_github_account(
        &mut self,
        origin: &str,
        account: Option<GitHubAccount>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(registration) = self.active.and_then(|id| self.registration(id)) else {
            return;
        };
        let Some(access) = &self.services.repositories else {
            return;
        };
        let tutorial_worktree =
            self.settings.github_tutorial.as_ref().filter(|state| {
                state.worktree == registration.id && state.completed_pull.is_none()
            });
        if tutorial_worktree.is_some_and(|state| {
            state.account.is_some() && !account.as_ref().is_some_and(|account| state.owns(account))
        }) {
            if let Some(state) = &mut self.dialog.github {
                state.error =
                    Some("Resume the tutorial with its original assigned GitHub account.".into());
            }
            cx.notify();
            return;
        }
        let result = access
            .service
            .assign_github_account(registration, origin, account.as_ref());
        let id = registration.id;
        if result.is_ok()
            && let Some(previous) = self.github_account(origin).cloned()
            && account.as_ref() != Some(&previous)
        {
            self.suppress_check_notifications(&previous, Some(id), cx);
        }
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if let Err(message) = result {
            state.error = Some(message.into());
            cx.notify();
            return;
        }
        if let Some(tutorial) = &mut self.settings.github_tutorial
            && tutorial.worktree == id
            && tutorial.account.is_none()
            && !tutorial.paused
        {
            tutorial.account = account.clone();
            self.queue_save(window, cx);
        }
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        if let Some(account) = account {
            state.assignments.insert(origin.into(), account);
        } else {
            state.assignments.remove(origin);
        }
        state.detail = None;
        state.list.clear();
        state.comparison = None;
        state.authoring = false;
        state.browse_repositories = false;
        state.cloneable.clear();
        state.publication = None;
        state.issues = None;
        state.repository_info = None;
        state.managed_repositories = None;
        state.contributors = None;
        state.clear_avatars();
        state.error = None;
        self.load_pull_requests(None, window, cx);
    }

    pub(super) fn open_pull_requests(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_github_pulls(None, window, cx);
    }

    pub(super) fn open_github_link(
        &mut self,
        link: GitHubLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_github_pulls(Some(link), window, cx);
    }

    pub(super) fn github_link_is_open(&self, link: &GitHubLink) -> bool {
        self.overlay == Some(Overlay::PullRequests)
            && self
                .dialog
                .github
                .as_ref()
                .is_some_and(|state| state.link.as_ref() == Some(link))
    }

    fn open_github_pulls(
        &mut self,
        link: Option<GitHubLink>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(github) = self.services.github.clone() else {
            self.report_open_error("GitHub services are unavailable on this host.".into(), cx);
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
        let Some(registration) = self.active.and_then(|id| self.registration(id)).cloned() else {
            return;
        };
        self.open(Overlay::PullRequests, window, cx);
        let cancel = CancelToken::default();
        let mut state = PullRequests::default();
        state.task = Some(cancel.clone());
        state.link = link.clone();
        state.account_host = self
            .settings
            .github_tutorial
            .as_ref()
            .filter(|tutorial| tutorial.worktree == registration.id)
            .and_then(|tutorial| {
                tutorial
                    .account
                    .as_ref()
                    .map(|account| account.origin.clone())
            });
        self.dialog.github = Some(state);
        let read = cancel.clone();
        let id = registration.id;
        let work = cx.background_spawn(async move {
            let inventory = git.collaboration_remotes(&registration, &read)?;
            let preferred = inventory
                .upstream
                .as_deref()
                .and_then(|upstream| upstream.split_once('/'))
                .map_or("origin", |(name, _)| name);
            let mut remotes = inventory
                .remotes
                .into_iter()
                .filter_map(|remote| {
                    let [address] = remote.fetch_urls.as_slice() else {
                        return None;
                    };
                    let identified = github.identify_remote(&remote.name, address)?;
                    Some((identified, remote.default_branch))
                })
                .collect::<Vec<_>>();
            remotes.sort_by_key(|(remote, _)| (remote.name != preferred, remote.name.clone()));
            let mut assignments = HashMap::new();
            let mut checked = HashSet::new();
            for (remote, _) in &remotes {
                let origin = &remote.repository.origin;
                if checked.insert(origin)
                    && let Some(account) = git.github_assignment(&registration, origin)?
                {
                    assignments.insert(origin.clone(), account);
                }
            }
            if remotes.is_empty() {
                for origin in github.origins() {
                    if let Some(account) = git.github_assignment(&registration, &origin)? {
                        assignments.insert(origin, account);
                    }
                }
            }
            Ok::<_, String>((remotes, assignments))
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = work.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled()
                    || shell.active != Some(id)
                    || shell.overlay != Some(Overlay::PullRequests)
                {
                    return;
                }
                if let Some(state) = shell.dialog.github.as_mut() {
                    state.task.take();
                    match result {
                        Ok((remotes, assignments)) => {
                            let selected = link.as_ref().map_or(Some(0), |link| remotes.iter().position(|(remote, _)| remote.repository == link.repository));
                            if let Some(selected) = selected {
                                state.selected = selected;
                                state.remotes = remotes;
                                state.assignments = assignments;
                                if state.pick_coauthors && !state.remotes.is_empty() {
                                    shell.load_github_contributors(window, cx);
                                } else {
                                    shell.load_pull_requests(link.as_ref().and_then(|link| link.pull), window, cx);
                                }
                            } else {
                                state.error = Some("The active worktree does not have a verified remote for this GitHub repository. Open its worktree and try the link again.".into());
                            }
                        }
                        Err(message) => state.error = Some(message),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn load_pull_requests(
        &mut self,
        number: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(github) = self.services.github.clone() else {
            return;
        };
        let account = self
            .dialog
            .github
            .as_ref()
            .and_then(|state| state.remotes.get(state.selected))
            .and_then(|(remote, _)| self.github_account(&remote.repository.origin))
            .cloned();
        let Some(state) = self.dialog.github.as_mut() else {
            return;
        };
        state.last_refresh = Some(std::time::Instant::now());
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let id = self.active;
        let repository = remote.repository.clone();
        let reviewed_repository = repository.clone();
        if let Some(previous) = state.task.take() {
            previous.cancel();
        }
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        state.error = None;
        state.requested_pull = number;
        state.rerun = None;
        state.workflow = None;
        let read = cancel.clone();
        let work = cx.background_spawn(async move {
            if let Some(number) = number {
                github
                    .pull_details(&repository, number, account.as_ref(), &read)
                    .map(|detail| (None, Some(detail)))
            } else {
                github
                    .list_pulls(&repository, account.as_ref(), &read)
                    .map(|list| (Some(list), None))
            }
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = work.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled()
                    || shell.active != id
                    || shell.overlay != Some(Overlay::PullRequests)
                {
                    return;
                }
                let mut read_ci = false;
                if let Some(state) = shell.dialog.github.as_mut() {
                    state.task.take();
                    match result {
                        Ok((list, detail)) => {
                            if let Some(worktree) = id {
                                let heads = list
                                    .iter()
                                    .flatten()
                                    .filter(|pull| pull.open)
                                    .map(|pull| (pull.head.tip.clone(), pull.number))
                                    .chain(detail.iter().filter(|detail| detail.pull.open).map(
                                        |detail| (detail.pull.head.tip.clone(), detail.pull.number),
                                    ))
                                    .take(100)
                                    .collect();
                                shell.recent_pull_context = Some(PullContext {
                                    worktree,
                                    repository: reviewed_repository,
                                    heads,
                                });
                            }
                            if let Some(list) = list {
                                state.list = list;
                                read_ci = true;
                            }
                            state.detail = detail;
                        }
                        Err(error) => state.error = Some(error),
                    }
                }
                shell.request_github_avatars(window, cx);
                if read_ci {
                    shell.request_pull_ci(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Desktop's CI status beside each pull request: one check-run read per open pull
    /// request, for the first twenty, cancelled when the list reloads or closes.
    fn request_pull_ci(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let account = self
            .dialog
            .github
            .as_ref()
            .and_then(|state| state.remotes.get(state.selected))
            .and_then(|(remote, _)| self.github_account(&remote.repository.origin))
            .cloned();
        let Some(state) = self.dialog.github.as_mut() else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let repository = remote.repository.clone();
        state.ci_reads.cancel();
        state.ci_reads = CancelToken::default();
        state.ci.clear();
        let cancel = state.ci_reads.clone();
        let pulls: Vec<GitHubPullRequest> = state
            .list
            .iter()
            .filter(|pull| pull.open)
            .take(20)
            .cloned()
            .collect();
        let read = cancel.clone();
        let work = cx.background_spawn(async move {
            pulls
                .iter()
                .take_while(|_| !read.is_cancelled())
                .map(|pull| {
                    let summary = service
                        .pull_check_runs(&repository, pull, account.as_ref(), &read)
                        .ok()
                        .and_then(|checks| desktop_core::CheckSummary::of(&checks));
                    (pull.number, summary)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |shell, cx| {
            let summaries = work.await;
            let _ = shell.update(cx, |shell, cx| {
                if cancel.is_cancelled() {
                    return;
                }
                if let Some(state) = shell.dialog.github.as_mut() {
                    state.ci.extend(summaries);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sign_in_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = self.dialog.github.as_mut() else {
            return;
        };
        let origin = state.account_origin().to_owned();
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        if let Some((service, sign_in)) = state.sign_in.take() {
            service.cancel_sign_in(sign_in.id);
        }
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        state.error = None;
        let read = cancel.clone();
        let worker_service = service.clone();
        let worker =
            cx.background_spawn(async move { worker_service.begin_sign_in(&origin, &read) });
        cx.spawn_in(window, async move |shell, cx| {
            let mut result = Some(worker.await);
            let _ = shell.update_in(cx, |shell, _, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                if let Some(state) = shell.dialog.github.as_mut() {
                    state.task.take();
                    match result.take().expect("Device sign-in result") {
                        Ok(sign_in) => state.sign_in = Some((service.clone(), sign_in)),
                        Err(error) => state.error = Some(error),
                    }
                    cx.notify();
                }
            });
            if let Some(Ok(sign_in)) = result {
                service.cancel_sign_in(sign_in.id);
            }
        })
        .detach();
        cx.notify();
    }

    fn browse_github_repositories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = self.dialog.github.as_ref() else {
            return;
        };
        let Some(account) = self.github_account(state.account_origin()).cloned() else {
            return;
        };
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        state.detail = None;
        state.comparison = None;
        state.authoring = false;
        state.publication = None;
        state.browse_repositories = true;
        state.issues = None;
        state.prune_review = None;
        state.cloneable.clear();
        state.error = None;
        self.search
            .update(cx, |field, cx| field.set_value("", window, cx));
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let worker =
            cx.background_spawn(async move { service.cloneable_repositories(&account, &read) });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, _, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                if let Some(state) = &mut shell.dialog.github {
                    state.task.take();
                    match result {
                        Ok(list) => state.cloneable = list,
                        Err(error) => state.error = Some(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn github_clone_view(
        &self,
        state: &PullRequests,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let filter = self.search.read(cx).value().trim().to_lowercase();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Input::new(&self.search).aria_label("Filter cloneable GitHub repositories"))
            .when(
                state.task.is_none() && state.error.is_none() && state.cloneable.is_empty(),
                |panel| panel.child(text!("No accessible repositories were found.")),
            )
            .children(
                state
                    .cloneable
                    .iter()
                    .enumerate()
                    .filter_map(|(row, target)| {
                        let name =
                            format!("{}/{}", target.repository.owner, target.repository.name);
                        (filter.is_empty() || name.contains(&filter)).then(|| {
                            let target = target.clone();
                            let label = format!(
                                "Clone {name}…{}",
                                if target.private { " · Private" } else { "" }
                            );
                            button(
                                ("github-clone-target", row),
                                label,
                                cfg!(windows),
                                colors,
                                cx.listener(move |shell, _, window, cx| {
                                    shell.open_clone_local(window, cx);
                                    shell.search.update(cx, |field, cx| {
                                        field.set_value(target.address.clone(), window, cx)
                                    });
                                    shell.clone_branch.update(cx, |field, cx| {
                                        field.set_value(target.default_branch.clone(), window, cx)
                                    });
                                }),
                            )
                            .text_left()
                        })
                    }),
            )
            .into_any_element()
    }

    fn continue_github_sign_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        let Some((service, sign_in)) = &state.sign_in else {
            return;
        };
        if state.task.is_some() {
            return;
        }
        cx.open_url(&sign_in.verification);
        let service = service.clone();
        let id = sign_in.id;
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let worker = cx.background_spawn(async move { service.finish_sign_in(id, &read) });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) {
                    return;
                }
                let Some(state) = shell.dialog.github.as_mut() else {
                    return;
                };
                state.task.take();
                state.sign_in.take();
                match result {
                    Ok(account) => {
                        let origin = account.origin.clone();
                        shell.set_github_account(&origin, Some(account), window, cx);
                    }
                    Err(error) => state.error = Some(error),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_github_page(&self, page: GitHubPage<'_>, cx: &Context<Self>) {
        if let Some(service) = &self.services.github
            && let Some(state) = &self.dialog.github
            && let Some((remote, _)) = state.remotes.get(state.selected)
            && let Some(url) = service.page(&remote.repository, page)
        {
            cx.open_url(&url);
        }
    }

    fn is_current_pull(&self, pull: &GitHubPullRequest, state: &PullRequests) -> bool {
        let Some(status) = self.inspection().map(|inspection| &inspection.status) else {
            return false;
        };
        let Some((target, _)) = state.remotes.get(state.selected) else {
            return false;
        };
        let Some((owner, name)) = pull.head.owner.as_ref().zip(pull.head.name.as_ref()) else {
            return false;
        };
        state.remotes.iter().any(|(source, _)| {
            source.repository.origin == target.repository.origin
                && source.repository.owner.eq_ignore_ascii_case(owner)
                && source.repository.name.eq_ignore_ascii_case(name)
                && status.upstream.as_deref()
                    == Some(&format!("{}/{}", source.name, pull.head.branch))
        })
    }

    fn open_pull_head_page(&self, page: GitHubPage<'_>, cx: &Context<Self>) {
        let Some(service) = &self.services.github else {
            return;
        };
        let Some(state) = &self.dialog.github else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let Some(pull) = state.detail.as_ref().map(|detail| &detail.pull) else {
            return;
        };
        let Some((owner, name)) = pull.head.owner.as_ref().zip(pull.head.name.as_ref()) else {
            return;
        };
        let mut source = remote.repository.clone();
        source.owner = owner.clone();
        source.name = name.clone();
        if let Some(url) = service.page(&source, page) {
            cx.open_url(&url);
        }
    }

    fn preview_github_pull(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.services.github.clone() else {
            return;
        };
        let Some(state) = &self.dialog.github else {
            return;
        };
        let Some((remote, default_branch)) = state.remotes.get(state.selected) else {
            return;
        };
        let repository = remote.repository.clone();
        let account = self.github_account(&repository.origin).cloned();
        let Some(inspection) = self.inspection() else {
            return;
        };
        let Some(local_tip) = inspection.status.head.clone() else {
            return;
        };
        let Some(branch) = inspection.status.branch.as_deref() else {
            return;
        };
        let reviewed_branch = branch.to_owned();
        let mut head = branch.to_owned();
        if let Some((tracked, source)) = state
            .remotes
            .iter()
            .filter_map(|(candidate, _)| {
                let tracking = inspection.status.upstream.as_deref()?;
                let branch = tracking.strip_prefix(&candidate.name)?.strip_prefix('/')?;
                Some((candidate, branch))
            })
            .max_by_key(|(candidate, _)| candidate.name.len())
        {
            if tracked.repository.origin != repository.origin {
                return;
            }
            head = if tracked.repository == repository {
                source.into()
            } else {
                format!("{}:{source}", tracked.repository.owner)
            };
        }
        let expected = if open { state.comparison.clone() } else { None };
        if open && expected.is_none() {
            return;
        }
        let base = self.search.read(cx).value().trim().to_owned();
        let base_name = if base.is_empty() {
            default_branch.as_deref()
        } else {
            Some(base.as_str())
        };
        let local = if open {
            None
        } else {
            base_name.and_then(|name| {
                let reference = format!("refs/remotes/{}/{name}", remote.name);
                let base = inspection
                    .refs
                    .iter()
                    .find(|row| row.name == reference && row.symbolic_target.is_none())?
                    .object
                    .clone();
                let registration = self.active.and_then(|id| self.registration(id))?.clone();
                let git = self.services.repositories.as_ref()?.service.clone();
                Some((
                    git,
                    registration,
                    desktop_core::ComparisonRange {
                        head: local_tip.clone(),
                        branch: reference,
                        base,
                    },
                    name.to_owned(),
                ))
            })
        };
        let prefer_local = inspection.status.upstream.is_none()
            || inspection
                .status
                .divergence
                .is_some_and(|(ahead, _)| ahead > 0);
        let Some(state) = &mut self.dialog.github else {
            return;
        };
        if let Some(task) = state.task.take() {
            task.cancel();
        }
        state.authoring = true;
        state.error = None;
        let cancel = CancelToken::default();
        state.task = Some(cancel.clone());
        let read = cancel.clone();
        let worker = cx.background_spawn(async move {
            let cached_preview = || -> Result<Option<GitHubComparison>, String> {
                let Some((git, registration, range, name)) = local.as_ref() else {
                    return Ok(None);
                };
                let (comparison, files) = git.compare_pull_paths(registration, range, &read)?;
                Ok(Some(GitHubComparison {
                    base: name.clone(),
                    head: head.clone(),
                    base_tip: range.base.clone(),
                    head_tip: range.head.clone(),
                    ahead: comparison.ahead.0,
                    behind: comparison.behind.0,
                    commits: comparison
                        .ahead
                        .1
                        .commits
                        .iter()
                        .map(|commit| (commit.id.clone(), commit.summary.clone()))
                        .collect(),
                    files: files
                        .into_iter()
                        .map(|file| (file.path.to_string(), file.description()))
                        .collect(),
                }))
            };
            if prefer_local && let Some(result) = cached_preview()? {
                return Ok((result, None, local_tip, true));
            }
            let result = service.compare(
                &repository,
                (!base.is_empty()).then_some(base.as_str()),
                &head,
                account.as_ref(),
                &read,
            );
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    if let Some(result) = cached_preview()? {
                        return Ok((result, None, local_tip, true));
                    }
                    return Err(error);
                }
            };
            let url = if open
                && expected.as_ref() == Some(&result)
                && result.head_tip == local_tip
                && result.ahead > 0
            {
                service.page(
                    &repository,
                    GitHubPage::Compare {
                        base: &result.base,
                        head: &result.head,
                    },
                )
            } else {
                None
            };
            Ok::<_, String>((result, url, local_tip, false))
        });
        cx.spawn_in(window, async move |shell, cx| {
            let result = worker.await;
            let _ = shell.update_in(cx, |shell, _, cx| {
                if cancel.is_cancelled() || shell.overlay != Some(Overlay::PullRequests) { return; }
                let current = shell.inspection().map(|inspection| (inspection.status.head.clone(), inspection.status.branch.clone()));
                let Some(state) = &mut shell.dialog.github else { return; };
                state.task.take();
                match result {
                    Ok((comparison, url, local_tip, local_preview)) => {
                        state.comparison = Some(comparison);
                        state.local_preview = local_preview;
                        if let Some(url) = url.filter(|_| current.as_ref().is_some_and(|(tip, branch)| tip.as_ref() == Some(&local_tip) && branch.as_ref() == Some(&reviewed_branch))) { cx.open_url(&url); }
                        else if open { state.error = Some("The base or head changed. Review the updated range before opening GitHub.".into()); }
                    }
                    Err(error) => { state.comparison = None; state.error = Some(error); }
                }
                cx.notify();
            });
        }).detach();
        cx.notify();
    }

    fn authoring_view(
        &self,
        state: &PullRequests,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let comparison = state.comparison.as_ref();
        let ready = state.task.is_none();
        let local = self
            .inspection()
            .and_then(|inspection| inspection.status.head.as_ref());
        let can_open = comparison
            .is_some_and(|comparison| local == Some(&comparison.head_tip) && comparison.ahead > 0)
            && state.error.is_none()
            && ready
            && !state.local_preview;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(crate::controls::field("Base branch for pull request", colors).child(Input::new(&self.search).aria_label("Base branch for pull request")))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "review-github-compare",
                        "Review base branch",
                        ready,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            shell.preview_github_pull(false, window, cx)
                        }),
                    ))
                    .child(crate::controls::primary_button(
                        "create-pull-browser",
                        "Create pull request",
                        can_open,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            shell.preview_github_pull(true, window, cx)
                        }),
                    ))
                    .child(button(
                        "publish-github-head",
                        "Publish branch…",
                        ready
                            && self.activity().idle()
                            && state.remotes.get(state.selected).is_some(),
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            let Some((remote, _)) = shell
                                .dialog.github
                                .as_ref()
                                .and_then(|state| state.remotes.get(state.selected))
                            else {
                                return;
                            };
                            // Normal Publish respects a configured upstream. A new branch uses the selected remote.
                            let remote = remote.name.clone();
                            let has_upstream = shell
                                .inspection()
                                .is_some_and(|inspection| inspection.status.upstream.is_some());
                            shell.preview_sync(
                                desktop_core::SyncKind::Push,
                                (!has_upstream).then_some(remote),
                                window,
                                cx,
                            );
                        }),
                    )),
            )
            .when_some(comparison, |panel, comparison| {
                use crate::controls::{Octicon, octicon, path_label, ref_chip};
                let commits = format!(
                    "{} commit{}",
                    comparison.ahead,
                    if comparison.ahead == 1 { "" } else { "s" }
                );
                // Desktop's header line: "Merge N commits into <base> from <head>."
                let summary = div()
                    .id("github-compare-range")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(text!(format!("Merge {commits} into")))
                    .child(ref_chip("github-compare-base", comparison.base.clone(), colors))
                    .child(div().child(gpui::Text::new_inaccessible("from".into())))
                    .child(ref_chip("github-compare-head", comparison.head.clone(), colors))
                    .aria_label(format!(
                        "Merge {commits} into {} from {}. {} behind.",
                        comparison.base, comparison.head, comparison.behind
                    ));
                let notes = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .text_color(colors.muted)
                    .when(state.local_preview, |notes| notes.child(text!("Showing the local tip against the last fetched base. Refresh from GitHub before creating a pull request.")))
                    .when(state.local_preview && comparison.commits.len() < comparison.ahead as usize, |notes| notes.child(text!("Showing the first page of commits.")))
                    .when(local != Some(&comparison.head_tip), |notes| {
                        notes.child(text!(
                            "Publish the current tip before opening this pull request."
                        ))
                    });
                if comparison.ahead == 0 {
                    // Desktop's "There are no changes." message.
                    return panel.child(summary).child(notes).child(
                        div()
                            .id("github-compare-empty")
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_2()
                            .py_6()
                            .child(octicon(Octicon::GIT_PULL_REQUEST, colors.muted).size(px(32.)))
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(text!("There are no changes.")),
                            )
                            .child(text!(format!(
                                "{} is up to date with all commits from {}.",
                                comparison.base, comparison.head
                            ))),
                    );
                }
                let showing_commits = state.preview_commits;
                let tabs = [
                    ("github-compare-files-tab", format!("Files changed ({})", comparison.files.len()), false),
                    ("github-compare-commits-tab", format!("Commits ({})", comparison.commits.len()), true),
                ]
                .map(|(id, label, commits_tab)| {
                    let selected = showing_commits == commits_tab;
                    crate::controls::plain_button_frame(
                        id,
                        label.clone(),
                        true,
                        colors,
                        cx.listener(move |shell, _, _, cx| {
                            if let Some(state) = &mut shell.dialog.github {
                                state.preview_commits = commits_tab;
                                cx.notify();
                            }
                        }),
                    )
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .flex_1()
                    .justify_center()
                    .h(px(crate::controls::metrics::TAB_BAR_HEIGHT))
                    .rounded_none()
                    .bg(gpui::transparent_black())
                    .border_0()
                    .border_b_2()
                    .border_color(if selected {
                        colors.tab_active
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |tab| tab.font_weight(gpui::FontWeight::SEMIBOLD))
                    .hover(|s| s.bg(colors.hover))
                    .child(gpui::Text::new_inaccessible(label.into()))
                });
                let row = |id: (&'static str, usize)| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap_2()
                        .min_h(px(29.))
                        .px_2()
                        .border_b_1()
                        .border_color(colors.border)
                };
                let rows: Vec<gpui::AnyElement> = if showing_commits {
                    comparison
                        .commits
                        .iter()
                        .enumerate()
                        .map(|(index, (tip, title))| {
                            row(("github-compare-commit", index))
                                .role(Role::ListItem)
                                .aria_label(format!("{title}, {}", tip.short()))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(gpui::Text::new_inaccessible(title.clone().into())),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .font_family(crate::controls::MONOSPACE_FAMILY)
                                        .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                        .text_color(colors.muted)
                                        .child(gpui::Text::new_inaccessible(tip.short().to_string().into())),
                                )
                                .into_any_element()
                        })
                        .collect()
                } else {
                    comparison
                        .files
                        .iter()
                        .enumerate()
                        .map(|(index, (file, status))| {
                            let (symbol, color) = match status.as_str() {
                                "added" | "copied" => (Octicon::DIFF_ADDED, colors.status_new),
                                "removed" => (Octicon::DIFF_REMOVED, colors.status_deleted),
                                "renamed" => (Octicon::DIFF_RENAMED, colors.status_renamed),
                                _ => (Octicon::DIFF_MODIFIED, colors.status_modified),
                            };
                            row(("github-compare-file", index))
                                .role(Role::ListItem)
                                .aria_label(format!("{file}, {status}"))
                                .child(path_label(file, colors).flex_1().min_w_0())
                                .child(octicon(symbol, color).flex_none())
                                .into_any_element()
                        })
                        .collect()
                };
                panel
                    .child(summary)
                    .child(notes)
                    .child(
                        div()
                            .id("github-compare-tabs")
                            .role(Role::TabList)
                            .flex()
                            .border_b_1()
                            .border_color(colors.border)
                            .children(tabs),
                    )
                    .child(
                        div()
                            .id("github-compare-list")
                            .role(Role::List)
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
            })
            .into_any_element()
    }

    fn checkout_pull(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .dialog
            .github
            .as_ref()
            .filter(|state| state.error.is_none() && state.task.is_none())
        else {
            return;
        };
        let Some((remote, _)) = state.remotes.get(state.selected) else {
            return;
        };
        let Some(detail) = state
            .detail
            .as_ref()
            .filter(|detail| detail.pull.open && detail.pull.head.repository_id.is_some())
        else {
            return;
        };
        let pull = &detail.pull;
        self.confirm_local(
            LocalAction::CheckoutPullRequest(PullCheckout {
                remote: remote.clone(),
                number: pull.number,
                tip: pull.head.tip.clone(),
                account: self.github_account(&remote.repository.origin).cloned(),
            }),
            format!(
                "Check out #{} at {} as local branch pr/{}?\n\n{}",
                pull.number,
                pull.head.tip.short(),
                pull.number,
                pull.title
            ),
            window,
            cx,
        );
    }

    pub(super) fn pull_requests_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(state) = &self.dialog.github else {
            return div().into_any_element();
        };
        let loading = state.task.is_some();
        let detail = state.detail.as_ref();
        let mut panel = div().flex().flex_col().gap_3();
        if self
            .settings
            .github_tutorial
            .as_ref()
            .is_some_and(|tutorial| {
                Some(tutorial.worktree) == self.active && tutorial.completed_pull.is_none()
            })
        {
            panel = panel.child(button(
                "return-to-github-tutorial",
                "Return to tutorial",
                !loading,
                colors,
                cx.listener(|shell, _, window, cx| shell.open_tutorial(window, cx)),
            ));
        }
        if let Some(form) = &state.publication {
            return panel
                .when_some(state.error.clone(), |panel, error| {
                    panel.child(status("github-error", error, true, colors))
                })
                .when(loading, |panel| {
                    panel.child(status(
                        "github-loading",
                        "Loading from GitHub…",
                        false,
                        colors,
                    ))
                })
                .child(self.github_publication_view(form, state, colors, cx))
                .into_any_element();
        }
        panel = panel.children(self.workflow_approval_view(colors, cx));
        if !loading
            && let Some(link) = state.link.as_ref()
            && state
                .remotes
                .get(state.selected)
                .is_some_and(|(remote, _)| remote.repository == link.repository)
            && let Some(inspection) = self.inspection()
        {
            let pr_branch = link.pull.map(|number| format!("pr/{number}"));
            let expected = link.branch.as_deref().or(pr_branch.as_deref());
            let current = inspection.status.branch.as_deref();
            if let Some(branch) =
                expected.filter(|branch| link.pull.is_none() && Some(*branch) != current)
            {
                let local = format!("refs/heads/{branch}");
                let remote = format!(
                    "refs/remotes/{}/{branch}",
                    state.remotes[state.selected].0.name
                );
                let target = inspection
                    .refs
                    .iter()
                    .find(|row| row.name == local)
                    .or_else(|| inspection.refs.iter().find(|row| row.name == remote))
                    .cloned();
                panel = panel.child(div().child(text!(format!("Linked branch: {branch}"))));
                if let Some(target) = target {
                    panel = panel.child(button(
                        "review-linked-branch",
                        "Review linked branch checkout…",
                        true,
                        colors,
                        cx.listener(move |shell, _, window, cx| {
                            let detail =
                                format!("Switch to {} at {}?", target.name, target.object.as_str());
                            let action = if target.name.starts_with("refs/heads/") {
                                LocalAction::SwitchBranch {
                                    branch: target.clone(),
                                    carry_changes: false,
                                }
                            } else {
                                LocalAction::CheckoutTracking(target.clone())
                            };
                            shell.confirm_local(action, detail, window, cx);
                        }),
                    ));
                } else {
                    panel =
                        panel.child(text!("Fetch this repository to inspect the linked branch."));
                }
            }
            if let Some(file) = &link.file {
                let path = desktop_core::GitPath::new(file.as_bytes().to_vec());
                let verified_tip = link.pull.is_none_or(|number| {
                    detail.is_some_and(|detail| {
                        detail.pull.number == number
                            && Some(&detail.pull.head.tip) == inspection.status.head.as_ref()
                    })
                });
                let ready = expected.is_none_or(|branch| Some(branch) == current) && verified_tip;
                panel = panel
                    .child(div().child(text!(format!("Linked file: {file}"))))
                    .child(button(
                        "reveal-linked-file",
                        "Show linked file in folder",
                        ready,
                        colors,
                        cx.listener(move |shell, _, window, cx| {
                            shell.launch_local_path(Some(path.clone()), true, window, cx)
                        }),
                    ));
            }
        }
        if !state.remotes.is_empty() {
            panel =
                panel.child(
                    div().flex().flex_wrap().gap_2().children(
                        state
                            .remotes
                            .iter()
                            .enumerate()
                            .map(|(index, (remote, _))| {
                                button(
                                    ("github-remote", index),
                                    format!(
                                        "{}/{}",
                                        remote.repository.owner, remote.repository.name
                                    ),
                                    index != state.selected,
                                    colors,
                                    cx.listener(move |shell, _, window, cx| {
                                        if let Some(state) = &mut shell.dialog.github {
                                            state.selected = index;
                                            state.link = None;
                                            state.prune_review = None;
                                            state.repository_info = None;
                                            state.managed_repositories = None;
                                            state.contributors = None;
                                            state.clear_avatars();
                                            state.publication = None;
                                            state.issues = None;
                                            state.detail = None;
                                            state.list.clear();
                                            state.comparison = None;
                                            state.authoring = false;
                                            state.browse_repositories = false;
                                            state.cloneable.clear();
                                            if let Some((service, sign_in)) = state.sign_in.take() {
                                                service.cancel_sign_in(sign_in.id);
                                            }
                                        }
                                        shell.load_pull_requests(None, window, cx);
                                    }),
                                )
                            }),
                    ),
                );
            panel = panel.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "refresh-pulls",
                        "Refresh",
                        !loading && state.sign_in.is_none(),
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            if shell
                                .dialog
                                .github
                                .as_ref()
                                .is_some_and(|state| state.authoring)
                            {
                                shell.preview_github_pull(false, window, cx);
                                return;
                            }
                            if shell
                                .dialog
                                .github
                                .as_ref()
                                .is_some_and(|state| state.browse_repositories)
                            {
                                shell.browse_github_repositories(window, cx);
                                return;
                            }
                            let number = shell
                                .dialog
                                .github
                                .as_ref()
                                .and_then(|state| state.requested_pull);
                            if shell
                                .dialog
                                .github
                                .as_ref()
                                .is_some_and(|state| state.issues.is_some())
                            {
                                shell.show_github_issues(window, cx);
                            } else {
                                shell.load_pull_requests(number, window, cx);
                            }
                        }),
                    ))
                    .child(button(
                        "open-github-repository",
                        "View on GitHub",
                        true,
                        colors,
                        cx.listener(|shell, _, _, cx| {
                            shell.open_github_page(GitHubPage::Repository, cx);
                        }),
                    ))
                    .child(button(
                        "github-contributors",
                        "Find contributors…",
                        !loading,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            shell.load_github_contributors(window, cx)
                        }),
                    ))
                    .child(button(
                        "github-repository-info",
                        "Repository and branch rules…",
                        !loading,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.load_repository_info(window, cx)),
                    ))
                    .child(button(
                        "review-github-prune",
                        "Review merged branches…",
                        !loading,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.review_github_prune(window, cx)),
                    ))
                    .child(button(
                        "new-github-issue",
                        "New issue…",
                        true,
                        colors,
                        cx.listener(|shell, _, _, cx| {
                            shell.open_github_page(GitHubPage::NewIssue, cx);
                        }),
                    ))
                    .child(button(
                        "list-github-issues",
                        if state.issues.is_some() {
                            "Back to pull requests"
                        } else {
                            "Issues"
                        },
                        !loading,
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            if let Some(state) = &mut shell.dialog.github
                                && state.issues.take().is_some()
                            {
                                state.error = None;
                                shell
                                    .search
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                cx.notify();
                            } else {
                                shell.show_github_issues(window, cx);
                            }
                        }),
                    ))
                    .child(button(
                        "new-github-pull",
                        if state.authoring {
                            "Open pull requests"
                        } else {
                            "Preview pull request…"
                        },
                        !loading
                            && !state.browse_repositories
                            && state.issues.is_none()
                            && state.publication.is_none()
                            && state.prune_review.is_none()
                            && self
                                .inspection()
                                .is_some_and(|inspection| inspection.status.branch.is_some()),
                        colors,
                        cx.listener(|shell, _, window, cx| {
                            let Some(state) = &mut shell.dialog.github else {
                                return;
                            };
                            if state.authoring {
                                state.authoring = false;
                                state.comparison = None;
                                state.error = None;
                                shell
                                    .search
                                    .update(cx, |field, cx| field.set_value("", window, cx));
                            } else {
                                state.detail = None;
                                state.requested_pull = None;
                                state.link = None;
                                let initial = state
                                    .remotes
                                    .get(state.selected)
                                    .and_then(|(_, branch)| branch.clone())
                                    .unwrap_or_default();
                                shell
                                    .search
                                    .update(cx, |field, cx| field.set_value(initial, window, cx));
                                shell.preview_github_pull(false, window, cx);
                            }
                            cx.notify();
                        }),
                    )),
            );
        }
        if !state.remotes.is_empty()
            || (state.task.is_none() && state.link.is_none())
            || state.sign_in.is_some()
        {
            if state.remotes.is_empty()
                && state.task.is_none()
                && state.sign_in.is_none()
                && let Some(service) = &self.services.github
                && self
                    .settings
                    .github_tutorial
                    .as_ref()
                    .is_none_or(|tutorial| {
                        Some(tutorial.worktree) != self.active || tutorial.account.is_none()
                    })
            {
                let origins = service.origins();
                if origins.len() > 1 {
                    panel = panel.child(div().flex().flex_wrap().gap_2().children(
                        origins.into_iter().enumerate().map(|(row, host)| {
                            button(
                                ("github-account-host", row),
                                host.clone(),
                                host != state.account_origin(),
                                colors,
                                cx.listener(move |shell, _, _, cx| {
                                    if let Some(state) = &mut shell.dialog.github {
                                        state.account_host = Some(host.clone());
                                        state.error = None;
                                        state.publication = None;
                                        state.cloneable.clear();
                                        state.browse_repositories = false;
                                    }
                                    cx.notify();
                                }),
                            )
                        }),
                    ));
                }
            }
            panel =
                panel.child(self.github_account_view(state.account_origin(), state, colors, cx));
        }
        if loading {
            panel = panel.child(status(
                "github-loading",
                "Loading from GitHub…",
                false,
                colors,
            ));
        }
        if let Some(error) = &state.error {
            panel = panel.child(status("github-error", error.clone(), true, colors));
            if detail.is_some() || !state.list.is_empty() {
                panel = panel.child(status(
                    "github-stale",
                    "Showing the last loaded results.",
                    false,
                    colors,
                ));
            }
        }
        if let Some(review) = &state.managed_repositories {
            return panel
                .child(self.managed_repositories_view(review, loading, colors, cx))
                .into_any_element();
        }
        if let Some(contributors) = &state.contributors {
            return panel
                .child(self.github_contributors_view(contributors, colors, cx))
                .into_any_element();
        }
        if let Some(review) = &state.repository_info {
            return panel
                .child(self.repository_info_view(review, colors, cx))
                .into_any_element();
        }
        if let Some(result) = &state.prune_review {
            if let Some(report) = self
                .active
                .and_then(|id| self.registration(id))
                .and_then(|row| row.location.as_ref())
                .and_then(|location| {
                    self.settings
                        .github_prune_reports
                        .iter()
                        .find(|row| row.common_identity == location.common_identity)
                })
            {
                panel = panel.child(text!(format!(
                    "Last background report: {} candidates",
                    report.candidates
                )));
            }
            panel = panel
                .child(
                    div()
                        .id("github-prune-heading")
                        .child(text!("Branch cleanup candidates")),
                )
                .child(button(
                    "close-github-prune-review",
                    "Close review",
                    true,
                    colors,
                    cx.listener(|shell, _, _, cx| {
                        if let Some(state) = &mut shell.dialog.github {
                            state.prune_review = None;
                        }
                        cx.notify();
                    }),
                ));
            return match result {
                Ok(candidates) if candidates.is_empty() => panel.child(text!("No branch cleanup candidates.")).into_any_element(),
                Ok(candidates) => panel.child(text!("These branches are merged into the last fetched default branch and have missing tracking refs."))
                    .children(candidates.iter().cloned().enumerate().map(|(row, candidate)| {
                        let remote = state.remotes.get(state.selected).map(|(remote, _)| remote.clone());
                        div().flex().items_center().gap_2().child(text!(candidate.branch.clone())).child(button(
                            ("github-prune-candidate", row), "Review deletion…", !loading && remote.is_some(), colors,
                            cx.listener(move |shell, _, window, cx| {
                                if let Some(remote) = &remote {
                                    let detail = format!("Delete local branch {} at {}? Its reviewed upstream {} is missing and its tip is merged into {}.", candidate.branch, candidate.tip.short(), candidate.missing_upstream, candidate.base);
                                    shell.confirm_local(LocalAction::PruneGitHubBranch { remote: remote.clone(), reviewed: candidate.clone() }, detail, window, cx);
                                }
                            }),
                        ))
                    })).into_any_element(),
                Err(error) => panel.child(status("github-prune-error", error.clone(), true, colors)).into_any_element(),
            };
        }
        if let Some(issues) = &state.issues {
            let filter = self.search.read(cx).value().trim().to_lowercase();
            panel
                .child(Input::new(&self.search).aria_label("Filter GitHub issues"))
                .when(
                    !loading && state.error.is_none() && issues.is_empty(),
                    |panel| panel.child(text!("No open issues.")),
                )
                .children(
                    issues
                        .iter()
                        .filter(|issue| issue.title.to_lowercase().contains(&filter))
                        .map(|issue| {
                            let number = issue.number;
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(self.github_avatar(
                                    &issue.author,
                                    issue.author_avatar.as_deref(),
                                    colors,
                                ))
                                .child(
                                    button(
                                        ("github-issue", number as usize),
                                        format!("#{number} {} · {}", issue.title, issue.author),
                                        true,
                                        colors,
                                        cx.listener(move |shell, _, _, cx| {
                                            shell.open_github_page(GitHubPage::Issue(number), cx)
                                        }),
                                    )
                                    .text_left(),
                                )
                        }),
                )
                .into_any_element()
        } else if state.browse_repositories {
            panel
                .child(self.github_clone_view(state, colors, cx))
                .into_any_element()
        } else if state.authoring {
            panel
                .child(self.authoring_view(state, colors, cx))
                .into_any_element()
        } else if let Some(detail) = detail {
            panel
                .child(self.pull_details_view(detail, colors, cx))
                .into_any_element()
        } else if !state.remotes.is_empty() {
            let filter = self.search.read(cx).value().trim().to_lowercase();
            let number = filter
                .trim_start_matches('#')
                .parse::<u64>()
                .ok()
                .filter(|number| *number > 0);
            panel
                .child(Input::new(&self.search).aria_label("Filter pull requests"))
                .when_some(number, |panel, number| {
                    panel.child(button(
                        "open-github-pull-number",
                        format!("Open #{number}"),
                        !loading,
                        colors,
                        cx.listener(move |shell, _, window, cx| {
                            shell.load_pull_requests(Some(number), window, cx)
                        }),
                    ))
                })
                .when(
                    !loading && state.error.is_none() && state.list.is_empty(),
                    |panel| {
                        panel.child(crate::controls::blankslate(
                            "no-pull-requests",
                            crate::illustrations::empty_no_pull_requests(),
                            "You're all set!",
                            Some("No open pull requests in this repository."),
                            colors,
                        ))
                    },
                )
                .children(
                    state
                        .list
                        .iter()
                        .filter(|pull| {
                            filter.is_empty()
                                || pull.title.to_lowercase().contains(&filter)
                                || pull.head.branch.to_lowercase().contains(&filter)
                                || format!("#{}", pull.number).contains(&filter)
                        })
                        .map(|pull| {
                            let number = pull.number;
                            let current = self.is_current_pull(pull, state);
                            // Desktop's pull request row: title (dimmed for drafts), then
                            // "#N opened … by author".
                            let opened = pull
                                .created_at
                                .as_deref()
                                .map(|when| crate::time::display(when, self.date_style()));
                            let subtitle = match &opened {
                                Some(when) => format!("#{number} opened {when} by {}", pull.author),
                                None => format!("#{number} by {}", pull.author),
                            };
                            let ci = state.ci.get(&number).copied().flatten();
                            let label = format!(
                                "#{number} {}{}{}{} · {}",
                                pull.title,
                                if pull.draft { " · Draft" } else { "" },
                                if current { " · Current branch" } else { "" },
                                match ci {
                                    Some(desktop_core::CheckSummary::Success) => " · Checks passed",
                                    Some(desktop_core::CheckSummary::Failure) => " · Checks failed",
                                    Some(desktop_core::CheckSummary::Pending) =>
                                        " · Checks running",
                                    None => "",
                                },
                                pull.author
                            );
                            crate::controls::plain_button_frame(
                                ("github-pull", number as usize),
                                label,
                                !loading,
                                colors,
                                cx.listener(move |shell, _, window, cx| {
                                    shell.load_pull_requests(Some(number), window, cx)
                                }),
                            )
                            .flex()
                            .items_center()
                            .gap_2()
                            .px(px(8.))
                            .py(px(6.))
                            .rounded(px(crate::controls::metrics::BUTTON_RADIUS))
                            .when(current, |row| row.bg(colors.selected))
                            .hover(|row| row.bg(colors.hover))
                            .child(crate::controls::octicon(
                                if pull.draft {
                                    crate::controls::Octicon::GIT_PULL_REQUEST_DRAFT
                                } else {
                                    crate::controls::Octicon::GIT_PULL_REQUEST
                                },
                                if pull.draft {
                                    colors.muted
                                } else {
                                    colors.status_new
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .when(pull.draft, |title| {
                                                        title.text_color(colors.muted)
                                                    })
                                                    .child(gpui::Text::new_inaccessible(
                                                        pull.title.clone().into(),
                                                    )),
                                            )
                                            // Desktop's CI status: dot, cross or check.
                                            .when_some(ci, |row, ci| {
                                                let (symbol, color) = match ci {
                                                    desktop_core::CheckSummary::Success => (
                                                        crate::controls::Octicon::CHECK,
                                                        colors.status_new,
                                                    ),
                                                    desktop_core::CheckSummary::Failure => {
                                                        (crate::controls::Octicon::X, colors.alert)
                                                    }
                                                    desktop_core::CheckSummary::Pending => (
                                                        crate::controls::Octicon::DOT_FILL,
                                                        colors.status_modified,
                                                    ),
                                                };
                                                row.child(
                                                    crate::controls::octicon(symbol, color)
                                                        .flex_none()
                                                        .size(px(12.)),
                                                )
                                            })
                                            .when(pull.draft, |row| {
                                                row.child(
                                                    div()
                                                        .flex_none()
                                                        .px(px(5.))
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(colors.border_strong)
                                                        .text_size(px(
                                                            crate::controls::metrics::FONT_SIZE_SM,
                                                        ))
                                                        .text_color(colors.muted)
                                                        .child(gpui::Text::new_inaccessible(
                                                            "Draft".into(),
                                                        )),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                                            .text_color(colors.muted)
                                            .child(gpui::Text::new_inaccessible(subtitle.into())),
                                    ),
                            )
                            .child(self.github_avatar(
                                &pull.author,
                                pull.author_avatar.as_deref(),
                                colors,
                            ))
                        }),
                )
                .into_any_element()
        } else {
            panel
                .when(!loading && state.error.is_none(), |panel| {
                    panel.child(text!("This worktree has no verified GitHub remote."))
                })
                .into_any_element()
        }
    }

    pub(super) fn github_account_view(
        &self,
        origin: &str,
        state: &PullRequests,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let Some(service) = &self.services.github else {
            return div().into_any_element();
        };
        let mut panel = div().flex().flex_wrap().gap_2().items_center();
        if let Some((_, sign_in)) = &state.sign_in {
            return panel
                .child(div().id("github-device-code").child(text!(format!(
                    "Enter code {} in your browser",
                    sign_in.code
                ))))
                .child(button(
                    "continue-github-sign-in",
                    "Open browser",
                    state.task.is_none(),
                    colors,
                    cx.listener(|shell, _, window, cx| shell.continue_github_sign_in(window, cx)),
                ))
                .child(button(
                    "cancel-github-sign-in",
                    "Cancel sign-in",
                    true,
                    colors,
                    cx.listener(|shell, _, window, cx| {
                        if let Some(state) = &mut shell.dialog.github
                            && let Some((service, sign_in)) = state.sign_in.take()
                        {
                            service.cancel_sign_in(sign_in.id);
                        }
                        shell.load_pull_requests(None, window, cx);
                    }),
                ))
                .into_any_element();
        }
        let selected = self.github_account(origin);
        let accounts = service.accounts(origin);
        if let Some(selected) = selected {
            panel = panel.child(
                div()
                    .id("github-account-label")
                    .child(text!(format!("GitHub account: {}", selected.login))),
            );
            let account = selected.clone();
            let manage = account.clone();
            let identity = account.clone();
            panel = panel.child(button(
                "review-assigned-commit-identity",
                "Use GitHub commit identity…",
                state.task.is_none(),
                colors,
                cx.listener(move |shell, _, window, cx| {
                    shell.review_assigned_commit_identity(identity.clone(), false, window, cx)
                }),
            ));
            panel = panel.child(button(
                "manage-account-repositories",
                "Manage repositories…",
                state.task.is_none(),
                colors,
                cx.listener(move |shell, _, window, cx| {
                    shell.manage_account_repositories(manage.clone(), window, cx)
                }),
            ));
            panel = panel.child(button(
                "github-account-sign-out",
                "Sign out",
                true,
                colors,
                cx.listener(move |shell, _, window, cx| {
                    shell.suppress_check_notifications(&account, None, cx);
                    let error = shell
                        .services
                        .github
                        .as_ref()
                        .and_then(|service| service.sign_out(&account).err());
                    // Keep the assignment explicit until the user chooses Public access or signs in again.
                    if let Some(state) = &mut shell.dialog.github {
                        state.list.clear();
                        state.detail = None;
                        state.comparison = None;
                        state.authoring = false;
                        state.browse_repositories = false;
                        state.cloneable.clear();
                        state.publication = None;
                        state.issues = None;
                        state.repository_info = None;
                        state.managed_repositories = None;
                        state.contributors = None;
                        state.clear_avatars();
                        if let Some(task) = state.task.take() {
                            task.cancel();
                        }
                    }
                    if let Some(error) = error {
                        if let Some(state) = &mut shell.dialog.github {
                            state.error = Some(error);
                        }
                        cx.notify();
                    } else {
                        shell.load_pull_requests(None, window, cx);
                    }
                }),
            ));
            panel = panel.child(button(
                "github-browse-repositories",
                if state.browse_repositories {
                    "Back to pull requests"
                } else {
                    "Browse repositories…"
                },
                state.task.is_none(),
                colors,
                cx.listener(|shell, _, window, cx| {
                    if let Some(state) = &mut shell.dialog.github
                        && state.browse_repositories
                    {
                        state.browse_repositories = false;
                        state.cloneable.clear();
                        shell
                            .search
                            .update(cx, |field, cx| field.set_value("", window, cx));
                        shell.load_pull_requests(None, window, cx);
                    } else {
                        shell.browse_github_repositories(window, cx);
                    }
                }),
            ));
            panel = panel.child(button(
                "github-publish-repository",
                "Publish repository…",
                state.task.is_none(),
                colors,
                cx.listener(|shell, _, window, cx| shell.open_github_publication(window, cx)),
            ));
            let origin = origin.to_owned();
            panel = panel.child(button(
                "github-account-public",
                "Public access",
                true,
                colors,
                cx.listener(move |shell, _, window, cx| {
                    shell.set_github_account(&origin, None, window, cx)
                }),
            ));
        }
        panel = panel.children(
            accounts
                .into_iter()
                .filter(|account| selected != Some(account))
                .map(|account| {
                    button(
                        ("use-github-account", account.id as usize),
                        format!("Use {}", account.login),
                        true,
                        colors,
                        cx.listener(move |shell, _, window, cx| {
                            shell.set_github_account(
                                &account.origin,
                                Some(account.clone()),
                                window,
                                cx,
                            )
                        }),
                    )
                }),
        );
        panel
            .when(service.sign_in_available(origin), |panel| {
                panel.child(button(
                    "github-sign-in",
                    "Sign in to GitHub…",
                    state.task.is_none(),
                    colors,
                    cx.listener(|shell, _, window, cx| shell.sign_in_github(window, cx)),
                ))
            })
            .into_any_element()
    }

    fn pull_details_view(
        &self,
        detail: &GitHubPullDetails,
        colors: Palette,
        cx: &Context<Self>,
    ) -> gpui::AnyElement {
        let pull = &detail.pull;
        let number = pull.number;
        let source_available = pull.head.owner.is_some() && pull.head.name.is_some();
        let branch = pull.head.branch.clone();
        let can_checkout = self.activity().idle()
            && pull.open
            && pull.head.repository_id.is_some()
            && self
                .dialog
                .github
                .as_ref()
                .is_some_and(|state| state.error.is_none() && state.task.is_none())
            && self.inspection().is_some_and(|inspection| {
                inspection.operation.is_none() && inspection.status.changes.is_empty()
            });
        let head = pull.head.owner.as_deref().map_or_else(
            || pull.head.branch.clone(),
            |owner| format!("{owner}:{}", pull.head.branch),
        );
        let checks = match &detail.checks {
            Ok(checks) if checks.is_empty() => div()
                .child(text!("No check runs reported."))
                .into_any_element(),
            Ok(checks) => div()
                .children(
                    checks
                        .iter()
                        .enumerate()
                        .map(|(row, check)| self.check_run_row(row, check, colors, cx)),
                )
                .into_any_element(),
            Err(error) => {
                status("github-checks-error", error.clone(), true, colors).into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "back-to-pulls",
                        "Back to pull requests",
                        true,
                        colors,
                        cx.listener(|shell, _, _, cx| {
                            if let Some(state) = &mut shell.dialog.github {
                                if let Some(task) = state.task.take() {
                                    task.cancel();
                                }
                                state.detail = None;
                                state.error = None;
                            }
                            cx.notify();
                        }),
                    ))
                    .child(button(
                        "view-pull-github",
                        "View pull request",
                        true,
                        colors,
                        cx.listener(move |shell, _, _, cx| {
                            shell.open_github_page(GitHubPage::Pull(number), cx)
                        }),
                    ))
                    .child(button(
                        "checkout-pull",
                        "Checkout…",
                        can_checkout,
                        colors,
                        cx.listener(|shell, _, window, cx| shell.checkout_pull(window, cx)),
                    ))
                    .child(button(
                        "view-pull-branch",
                        "View source branch",
                        source_available,
                        colors,
                        cx.listener(move |shell, _, _, cx| {
                            shell.open_pull_head_page(GitHubPage::Branch(&branch), cx)
                        }),
                    )),
            )
            // Desktop's pull request quick view: the title with its muted number, then who wants
            // to merge which branch into which.
            .child(
                div()
                    .id("github-pull-title")
                    .role(Role::Heading)
                    .aria_level(2)
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .text_size(px(crate::controls::metrics::FONT_SIZE_MD))
                    .aria_label(format!("{} #{number}", pull.title))
                    .child(
                        div()
                            .font_semibold()
                            .child(gpui::Text::new_inaccessible(pull.title.clone().into())),
                    )
                    .child(
                        div()
                            .text_color(colors.muted)
                            .child(gpui::Text::new_inaccessible(format!("#{number}").into())),
                    ),
            )
            .child(
                div()
                    .id("github-pull-head")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_size(px(crate::controls::metrics::FONT_SIZE_SM))
                    .text_color(colors.muted)
                    .aria_label(format!(
                        "{} wants to merge into {} from {head}",
                        pull.author, pull.base
                    ))
                    .child(self.github_avatar(&pull.author, pull.author_avatar.as_deref(), colors))
                    .child(gpui::Text::new_inaccessible(
                        format!("{} wants to merge into", pull.author).into(),
                    ))
                    .child(crate::controls::ref_chip(
                        "github-pull-base",
                        pull.base.clone(),
                        colors,
                    ))
                    .child(gpui::Text::new_inaccessible("from".into()))
                    .child(crate::controls::ref_chip(
                        "github-pull-source",
                        head.clone(),
                        colors,
                    )),
            )
            .when(!pull.open, |panel| {
                panel.child(text!("This pull request is closed."))
            })
            .when(pull.head.repository_id.is_none(), |panel| {
                panel.child(text!("The source repository is unavailable."))
            })
            .when(!detail.description.is_empty(), |panel| {
                panel.child(div().id("github-pull-description").child(text!(
                    detail.description.chars().take(6000).collect::<String>()
                )))
            })
            .child(
                div()
                    .id("github-checks-heading")
                    .font_semibold()
                    .child(text!("Checks")),
            )
            .child(checks)
            .child(button(
                "open-github-actions",
                "Review workflow approvals on GitHub",
                source_available,
                colors,
                cx.listener(|shell, _, _, cx| shell.open_pull_head_page(GitHubPage::Actions, cx)),
            ))
            .children(self.check_action_view(colors, cx))
            .when_some(detail.checks_note.clone(), |panel, note| {
                panel.child(status("github-checks-partial", note, true, colors))
            })
            .child(
                div()
                    .id("github-commits-heading")
                    .font_semibold()
                    .child(text!(format!("Commits ({})", detail.commits.len()))),
            )
            .children(detail.commits.iter().enumerate().map(|(row, commit)| {
                let tip = commit.tip.clone();
                let author = commit.author.as_deref().unwrap_or("Unknown author");
                let label = format!("{}  {} · {author}", tip.short(), commit.subject);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(self.github_avatar(author, commit.author_avatar.as_deref(), colors))
                    .child(
                        button(
                            ("github-commit", row),
                            label,
                            source_available,
                            colors,
                            cx.listener(move |shell, _, _, cx| {
                                shell.open_pull_head_page(GitHubPage::Commit(&tip), cx)
                            }),
                        )
                        .text_left(),
                    )
            }))
            .child(
                div()
                    .id("github-files-heading")
                    .font_semibold()
                    .child(text!(format!("Changed files ({})", detail.files.len()))),
            )
            .children(
                detail
                    .files
                    .iter()
                    .enumerate()
                    .map(|(row, (file, status))| {
                        let label = format!("{status}  {file}");
                        let tip = pull.head.tip.clone();
                        let file = file.clone();
                        button(
                            ("github-file", row),
                            label,
                            source_available && status != "removed",
                            colors,
                            cx.listener(move |shell, _, _, cx| {
                                shell.open_pull_head_page(GitHubPage::File(&tip, &file), cx)
                            }),
                        )
                        .text_left()
                    }),
            )
            .into_any_element()
    }
}
