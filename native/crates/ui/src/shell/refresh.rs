use super::*;
use desktop_core::Worktree;
use std::time::Duration;

pub(super) struct Monitoring {
    target: Worktree,
    _task: Task<()>,
}

impl Shell {
    pub(super) fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(repository) = self.active else {
            return;
        };
        if self.quitting || self.registration_edit {
            return;
        }
        if self.activity().busy() {
            self.refresh_pending = true;
        } else if self.session_task.is_some() {
            self.invalidate_worktree_review(cx);
            self.refresh_pending = true;
        } else {
            self.invalidate_worktree_review(cx);
            self.read_session(repository, true, window, cx);
        }
    }

    pub(super) fn read_session(
        &mut self,
        repository: RepositoryId,
        refreshing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, token) = if refreshing {
            self.session.refresh(repository)
        } else {
            self.session.select(repository)
        };
        let registration = self.registration(repository).cloned();
        let service = Arc::clone(&self.services.sessions);
        // Desktop knows a repository's remotes: read their configuration after the inspection
        // on the same worker, so it adds no Git process running alongside.
        let known = self.remote_facts.get(&repository).copied();
        let due = std::mem::take(&mut self.remote_facts_due) || known.is_none();
        let remote_reader =
            self.services
                .github
                .clone()
                .zip(registration.clone())
                .map(|(github, registration)| {
                    let git = self.services.repositories.service.clone();
                    (github, git, registration)
                });
        let queued = std::time::Instant::now();
        let timings = std::env::var_os("DESKTOP_NATIVE_GIT_TIMINGS").is_some();
        let worker = cx.background_spawn(async move {
            if timings {
                eprintln!(
                    "repository inspection queued {} ms",
                    queued.elapsed().as_millis()
                );
            }
            let result = service.load(repository, registration.as_ref(), token);
            let worktree = match &result {
                desktop_core::SessionOutcome::Ready(snapshot) => snapshot
                    .inspection
                    .as_ref()
                    .map(|inspection| &inspection.worktree),
                _ => None,
            };
            let config = worktree.and_then(|worktree| {
                let file = std::fs::metadata(worktree.common_dir.join("config")).ok()?;
                Some((file.modified().ok()?, file.len()))
            });
            let fetched = worktree.and_then(|worktree| fetch_time(&worktree.git_dir));
            let facts = remote_reader
                .filter(|_| due || known.is_some_and(|known| known.config != config))
                .and_then(|(github, git, registration)| {
                    remote_facts(github.as_ref(), git.as_ref(), &registration, config)
                });
            (result, facts, fetched)
        });
        self.session_task = Some(cx.spawn_in(window, async move |weak, cx| {
            let (result, facts, fetched) = worker.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                let before = shell.inspection().cloned();
                if !shell.session.publish(id, result) {
                    // Nothing took what this one read.
                    shell.remote_facts_due |= due;
                    return;
                }
                if let Some(facts) = facts {
                    shell.remote_facts.insert(repository, facts);
                    if refreshing {
                        shell.read_github_repository(repository, window, cx);
                    }
                }
                shell.last_fetch = fetched.map(|time| (repository, time));
                shell.session_task.take();
                let after = shell.inspection().cloned();
                if let Some(after) = &after {
                    shell.startup_milestone("repository_shown");
                    shell.observe_tutorial(after, window, cx);
                    shell.unavailable_repositories.remove(&repository);
                    shell.remember_recent_repository(repository);
                    if !refreshing
                        && let Some(registration) = shell.registration(repository).cloned()
                    {
                        shell.remember_registration(registration);
                    }
                    shell.error = None;
                    shell.changes.reconcile(&after.status.changes);
                    shell.reconcile_partials(repository, &after.status);
                    shell.commit_author_stale = true;
                    let history_changed = before.as_ref().is_none_or(|previous| {
                        previous.worktree != after.worktree
                            || previous.status.head != after.status.head
                            || previous.status.branch != after.status.branch
                            || previous.history != after.history
                            || previous.history_error != after.history_error
                    });
                    if shell.comparison_changed(after, cx)
                        || (history_changed && shell.comparing(cx))
                    {
                        shell.invalidate_comparison(cx);
                    } else if history_changed {
                        shell.reset_history(cx);
                    }
                    shell.monitor(repository, &after.worktree, before.is_none(), window, cx);
                    shell.schedule_background_fetch(repository, window, cx);
                    // Read the remotes again on the next refresh when remote-tracking refs change.
                    let remotes = |inspection: &desktop_core::Inspection| {
                        inspection
                            .refs
                            .iter()
                            .filter_map(|reference| {
                                reference
                                    .name
                                    .strip_prefix("refs/remotes/")?
                                    .split_once('/')
                            })
                            .map(|(remote, _)| remote.to_owned())
                            .collect::<std::collections::BTreeSet<_>>()
                    };
                    if before
                        .as_ref()
                        .is_some_and(|before| remotes(before) != remotes(after))
                    {
                        shell.remote_facts_due = true;
                    }
                    if shell.tab == Tab::Changes {
                        shell.sync_worktree_review(window, cx);
                    }
                } else {
                    shell.stop_background_fetch();
                    shell.clear_review(cx);
                    if matches!(shell.session.state(), SessionState::Missing(_)) {
                        shell.unavailable_repositories.insert(repository);
                    }
                    shell.reset_comparison(cx);
                }
                if let SessionState::Failed(_, message) = shell.session.state() {
                    shell.error = Some(message.clone().into());
                    if !refreshing && shell.folder_prompt.is_none() && !shell.quitting {
                        shell.open(Overlay::Error, window, cx);
                    }
                }
                shell.finish_github_link(repository, window, cx);
                if std::mem::take(&mut shell.refresh_pending) {
                    shell.refresh(window, cx);
                } else {
                    shell.maybe_auto_suggest_conflicts(repository, window, cx);
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn schedule_background_fetch(
        &mut self,
        repository: RepositoryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting || self.background_fetch.is_some() {
            return;
        }
        let Some(registration) = self.registration(repository).cloned() else {
            return;
        };
        let access = &self.services.repositories;
        let service = Arc::clone(&access.service);
        let executor = cx.background_executor().clone();
        let cancel = CancelToken::default();
        let mut worker_cancel = cancel.clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            loop {
                executor.timer(Duration::from_secs(300)).await;
                let readiness = weak.update_in(cx, |shell, _, _| {
                    (shell.active == Some(repository) && !shell.quitting).then(|| {
                        shell.activity().undisturbed()
                            && shell
                                .inspection()
                                .is_some_and(|inspection| inspection.operation.is_none())
                    })
                });
                match readiness {
                    Ok(Some(true)) if !worker_cancel.is_cancelled() => {}
                    Ok(Some(false)) => continue,
                    _ => break,
                }
                let service = service.clone();
                let registration = registration.clone();
                // Each fetch reports its own progress, which the toolbar button shows.
                let cancel = CancelToken::tracking_background_transfer();
                let shown = weak.update_in(cx, |shell, window, cx| {
                    let Some((_, current)) = &mut shell.background_fetch else {
                        return false;
                    };
                    *current = cancel.clone();
                    shell.background_transfer = Some(cancel.clone());
                    shell.watch_background_transfer(cancel.clone(), window, cx);
                    cx.notify();
                    true
                });
                if !matches!(shown, Ok(true)) {
                    break;
                }
                worker_cancel = cancel.clone();
                let result = cx
                    .background_spawn(
                        async move { service.background_fetch(&registration, &cancel) },
                    )
                    .await;
                let _ = weak.update(cx, |shell, cx| {
                    shell.background_transfer.take();
                    shell.read_fetch_time(cx);
                    cx.notify();
                });
                if matches!(
                    result,
                    Some(
                        desktop_core::LocalOutcome::Applied(_)
                            | desktop_core::LocalOutcome::Inspect(_)
                    )
                ) {
                    let _ = weak.update_in(cx, |shell, window, cx| {
                        if shell.active == Some(repository) && !shell.quitting {
                            shell.refresh(window, cx);
                        }
                    });
                }
            }
        });
        self.background_fetch = Some((task, cancel));
    }

    /// Reads when the open repository last fetched, for the toolbar.
    pub(super) fn read_fetch_time(&mut self, cx: &mut Context<Self>) {
        let (Some(repository), Some(inspection)) = (self.active, self.inspection()) else {
            return;
        };
        let directory = inspection.worktree.git_dir.clone();
        let worker = cx.background_spawn(async move { fetch_time(&directory) });
        cx.spawn(async move |weak, cx| {
            let time = worker.await;
            let _ = weak.update(cx, |shell, cx| {
                if shell.active == Some(repository) {
                    shell.last_fetch = time.map(|time| (repository, time));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn stop_background_fetch(&mut self) {
        if let Some((_, cancel)) = self.background_fetch.take() {
            cancel.cancel();
        }
        self.background_transfer = None;
    }

    fn monitor(
        &mut self,
        repository: RepositoryId,
        worktree: &Worktree,
        recovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting
            || (!recovered
                && self
                    .monitoring
                    .as_ref()
                    .is_some_and(|monitor| monitor.target == *worktree))
        {
            return;
        }
        let access = &self.services.repositories;
        let service = Arc::clone(&access.service);
        let target = worktree.clone();
        let (events, receiver) = async_channel::bounded(1);
        let initial = events.clone();
        let worker = cx.background_spawn(async move {
            service.watch(
                &target,
                Box::new(move || {
                    let _ = events.try_send(());
                }),
            )
        });
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |weak, cx| {
            let _subscription = match worker.await {
                Ok(subscription) => subscription,
                Err(message) => {
                    let _ = weak.update_in(cx, |shell, _, cx| {
                        // A later focus or manual refresh can attempt a fresh subscription.
                        shell.monitoring.take();
                        shell.notify_error(message);
                        cx.notify();
                    });
                    return;
                }
            };
            // Read once more after registration, in case a file changed during watcher setup.
            let _ = initial.try_send(());
            drop(initial);
            while receiver.recv().await.is_ok() {
                executor.timer(Duration::from_millis(200)).await;
                let _ = receiver.try_recv();
                if weak
                    .update_in(cx, |shell, window, cx| {
                        if shell.active != Some(repository) || shell.quitting {
                            return false;
                        }
                        shell.refresh(window, cx);
                        true
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        });
        self.monitoring = Some(Monitoring {
            target: worktree.clone(),
            _task: task,
        });
    }
}

/// When a repository last fetched, in seconds since 1970. Git leaves the file empty when a
/// fetch fails.
fn fetch_time(git_dir: &std::path::Path) -> Option<i64> {
    let file = std::fs::metadata(git_dir.join("FETCH_HEAD"))
        .ok()
        .filter(|file| file.len() > 0)?;
    let since = file
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    Some(since.as_secs() as i64)
}

/// Whether a repository has remotes, and whether one is on GitHub, from its configuration.
fn remote_facts(
    github: &dyn desktop_core::GitHubService,
    git: &dyn desktop_core::RepositoryService,
    registration: &Registration,
    config: Option<(std::time::SystemTime, u64)>,
) -> Option<RemoteFacts> {
    let inventory = git
        .remote_inventory(registration, &CancelToken::default())
        .ok()?;
    Some(RemoteFacts {
        config,
        any: !inventory.remotes.is_empty(),
        github: inventory.remotes.iter().any(|remote| {
            remote
                .fetch_urls
                .first()
                .is_some_and(|url| github.identify_remote(&remote.name, url).is_some())
        }),
    })
}
