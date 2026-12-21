use super::*;
use desktop_core::{GitHubCheckWatch, GitHubFailureHistory, GitHubLink};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_secs(90);
const MAX_WATCHES: usize = 8;

#[derive(Default)]
pub(super) struct Notifications {
    _clock: Option<Task<()>>,
    request: Option<CancelToken>,
    next: Option<Instant>,
    cursor: usize,
    seen: Vec<(GitHubCheckWatch, GitHubFailureHistory)>,
    pending: Vec<(SharedString, GitHubCheckWatch)>,
    queued: Option<GitHubCheckWatch>,
}

impl Drop for Notifications {
    fn drop(&mut self) {
        if let Some(token) = &self.request {
            token.cancel();
        }
    }
}

impl Shell {
    pub(super) fn start_check_clock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.services.github.is_none() {
            return;
        }
        let handle = window.window_handle();
        let shell = cx.weak_entity();
        cx.on_system_notification_response(move |response, cx| {
            if response
                .action_id
                .as_deref()
                .is_some_and(|action| action != "view-checks")
            {
                return;
            }
            let _ = handle.update(cx, |_, window, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.activate_check_notice(&response.tag, window, cx);
                });
            });
        });
        let timer = cx.background_executor().clone();
        let tick = self
            .services
            .github_check_poll_interval
            .map_or(Duration::from_secs(15), |interval| interval / 3);
        self.github_notifications._clock = Some(cx.spawn_in(window, async move |weak, cx| {
            loop {
                timer.timer(tick).await;
                if weak
                    .update_in(cx, |shell, window, cx| {
                        shell.poll_check_notifications(window, cx);
                        shell.schedule_github_prune_review(window, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn activate_check_notice(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.quitting {
            return;
        }
        let Some((_, watch)) = self
            .github_notifications
            .pending
            .iter()
            .find(|(pending, _)| pending.as_ref() == tag)
            .cloned()
        else {
            return;
        };
        window.activate_window();
        if self.check_notice_ready() {
            self.open_check_notice(&watch, window, cx);
        } else {
            self.github_notifications.queued = Some(watch);
        }
    }

    pub(super) fn poll_check_notifications(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.check_notice_ready()
            && let Some(watch) = self.github_notifications.queued.take()
        {
            self.open_check_notice(&watch, window, cx);
        }
        let observer = &self.github_notifications;
        if self.quitting
            || self.settings.github_check_watches.is_empty()
            || observer.request.is_some()
            || observer.next.is_some_and(|next| next > Instant::now())
        {
            return;
        }
        let (Some(github), Some(access)) = (&self.services.github, &self.services.repositories)
        else {
            return;
        };
        let watches = &self.settings.github_check_watches;
        let index = observer.cursor % watches.len();
        let watch = watches[index].clone();
        let registration = self.registration(watch.worktree).cloned();
        let git = access.service.clone();
        let github = github.clone();
        let token = CancelToken::default();
        self.github_notifications.cursor = (index + 1) % watches.len();
        let interval = self.services.github_check_poll_interval.unwrap_or(POLL);
        self.github_notifications.next =
            Some(Instant::now() + interval / watches.len().clamp(1, MAX_WATCHES) as u32);
        self.github_notifications.request = Some(token.clone());
        let read = token.clone();
        let target = watch.clone();
        let result = cx.background_spawn(async move {
            let Some(registration) = registration else {
                return Ok(None);
            };
            let assigned = || {
                git.github_assignment(&registration, &target.repository.origin)
                    .is_ok_and(|row| {
                        row.is_some_and(|row| {
                            row.id == target.account.id && row.origin == target.account.origin
                        })
                    })
            };
            if !assigned()
                || !github
                    .accounts(&target.account.origin)
                    .iter()
                    .any(|account| account.id == target.account.id)
            {
                return Ok(None);
            }
            let remotes = git.collaboration_remotes(&registration, &read)?;
            if !remotes.remotes.iter().any(|remote| {
                remote
                    .fetch_urls
                    .first()
                    .and_then(|url| github.identify_remote(&remote.name, url))
                    .is_some_and(|remote| remote.repository == target.repository)
            }) {
                return Ok(None);
            }
            let response = github.watched_checks(&target, &read)?;
            if !assigned() {
                return Ok(None);
            }
            Ok::<_, String>(response)
        });
        cx.spawn_in(window, async move |weak, cx| {
            let result = result.await;
            let _ = weak.update_in(cx, |shell, window, cx| {
                let observer = &mut shell.github_notifications;
                observer.request.take();
                if token.is_cancelled() || !shell.settings.github_check_watches.contains(&watch) {
                    return;
                }
                match result {
                    Ok(Some((tip, checks))) => {
                        let index = observer
                            .seen
                            .iter()
                            .position(|(saved, _)| saved == &watch)
                            .unwrap_or(observer.seen.len());
                        if index == observer.seen.len() {
                            observer
                                .seen
                                .push((watch.clone(), GitHubFailureHistory::default()));
                        }
                        if observer.seen[index].1.observe(tip, &checks)
                            && !observer.pending.iter().any(|(_, saved)| saved == &watch)
                        {
                            let epoch = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_nanos();
                            let tag: SharedString =
                                format!("check-{}-{epoch}", std::process::id()).into();
                            observer.pending.push((tag.clone(), watch));
                            shell.show_check_notice(tag, window, cx);
                        }
                    }
                    Ok(None) => {
                        observer.seen.retain(|(saved, _)| saved != &watch);
                        shell.dismiss_check_notices(|saved| saved == &watch, cx);
                    }
                    // Withdraw inaccessible notices while retaining the baseline for reconnects.
                    Err(_) => shell.dismiss_check_notices(|saved| saved == &watch, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_check_notice(&self, tag: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        let Some(platform) = self.services.github_toast.clone() else {
            cx.show_system_notification(gpui::SystemNotification {
                tag,
                title: "A pull request check failed".into(),
                body: "Open Desktop Native to review the checks.".into(),
                actions: vec![gpui::SystemNotificationAction {
                    id: "view-checks".into(),
                    label: "View checks".into(),
                }],
            });
            return;
        };
        let display = platform.clone();
        let showing = tag.clone();
        let worker = cx.background_spawn(async move { display(&showing, true) });
        cx.spawn_in(window, async move |weak, cx| {
            if worker.await {
                let _ = weak.update_in(cx, |shell, _, cx| {
                    if !shell
                        .github_notifications
                        .pending
                        .iter()
                        .any(|(pending, _)| pending == &tag)
                    {
                        cx.background_spawn(async move {
                            platform(&tag, false);
                        })
                        .detach();
                    }
                });
            }
        })
        .detach();
    }

    pub(super) fn toggle_check_notifications(
        &mut self,
        watch: GitHubCheckWatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.settings.github_check_watches.contains(&watch) {
            self.settings
                .github_check_watches
                .retain(|saved| saved != &watch);
            self.github_notifications
                .seen
                .retain(|(saved, _)| saved != &watch);
            self.dismiss_check_notices(|saved| saved == &watch, cx);
        } else if self.settings.github_check_watches.len() < MAX_WATCHES {
            self.settings.github_check_watches.push(watch);
        } else {
            self.notice = Some("Turn off an existing check watch before adding another.".into());
            cx.notify();
            return;
        }
        self.github_notifications.next = None;
        self.queue_save(window, cx);
        self.poll_check_notifications(window, cx);
        cx.notify();
    }

    pub(super) fn suppress_check_notifications(
        &mut self,
        account: &desktop_core::GitHubAccount,
        worktree: Option<RepositoryId>,
        cx: &mut Context<Self>,
    ) {
        let group = worktree
            .and_then(|id| self.registration(id))
            .and_then(|row| row.location.as_ref())
            .map(|location| location.common_identity);
        let worktrees = self
            .services
            .repositories
            .as_ref()
            .map(|access| {
                access
                    .registrations
                    .iter()
                    .filter(|row| {
                        row.location
                            .as_ref()
                            .is_some_and(|location| Some(location.common_identity) == group)
                    })
                    .map(|row| row.id)
                    .collect::<HashSet<_>>()
            })
            .unwrap_or_default();
        let matches = |watch: &GitHubCheckWatch| {
            watch.account.origin == account.origin
                && watch.account.id == account.id
                && worktree
                    .is_none_or(|id| id == watch.worktree || worktrees.contains(&watch.worktree))
        };
        self.dismiss_check_notices(matches, cx);
        self.github_notifications
            .seen
            .retain(|(watch, _)| !matches(watch));
        if let Some(token) = &self.github_notifications.request {
            token.cancel();
        }
    }

    fn dismiss_check_notices(
        &mut self,
        matching: impl Fn(&GitHubCheckWatch) -> bool,
        cx: &Context<Self>,
    ) {
        if self
            .github_notifications
            .queued
            .as_ref()
            .is_some_and(&matching)
        {
            self.github_notifications.queued = None;
        }
        let platform = self.services.github_toast.clone();
        self.github_notifications.pending.retain(|(tag, watch)| {
            if !matching(watch) {
                return true;
            }
            if let Some(platform) = platform.clone() {
                let tag = tag.clone();
                cx.background_spawn(async move {
                    platform(&tag, false);
                })
                .detach();
            } else {
                cx.dismiss_system_notification(tag).detach();
            }
            false
        });
    }

    fn check_notice_ready(&self) -> bool {
        self.overlay.is_none()
            && self.local_task.is_none()
            && self.session_task.is_none()
            && self.folder_prompt.is_none()
            && !self.registration_edit
            && !self.quitting
            && self.github_link_search.is_none()
            && self.pending_github_link.is_none()
            && self.settings.onboarding == Onboarding::Ready
    }

    fn open_check_notice(
        &mut self,
        watch: &GitHubCheckWatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let assignment_ok = self
            .services
            .repositories
            .as_ref()
            .zip(self.registration(watch.worktree))
            .is_some_and(|(access, registration)| {
                access
                    .service
                    .github_assignment(registration, &watch.repository.origin)
                    .is_ok_and(|row| {
                        row.is_some_and(|row| {
                            row.origin == watch.account.origin && row.id == watch.account.id
                        })
                    })
            });
        let signed_in = self.services.github.as_ref().is_some_and(|service| {
            service
                .accounts(&watch.account.origin)
                .iter()
                .any(|account| account.id == watch.account.id)
        });
        self.dismiss_check_notices(|saved| saved == watch, cx);
        if assignment_ok && signed_in {
            let link = GitHubLink {
                repository: watch.repository.clone(),
                pull: Some(watch.pull),
                branch: None,
                file: None,
            };
            if self.active == Some(watch.worktree) && self.inspection().is_some() {
                self.open_github_link(link, window, cx);
            } else {
                self.pending_github_link = Some((watch.worktree, link));
                self.load(watch.worktree, window, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn check_notice_view(
        &self,
        colors: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (_, watch) = self.github_notifications.pending.first()?.clone();
        let enabled = self.check_notice_ready();
        Some(
            div()
                .flex()
                .gap_2()
                .items_center()
                .px_3()
                .child(status(
                    "github-failed-check-notice",
                    "A watched pull request check failed.",
                    false,
                    colors,
                ))
                .child(button(
                    "open-github-failed-check",
                    "View checks",
                    enabled,
                    colors,
                    cx.listener(move |shell, _, window, cx| {
                        shell.open_check_notice(&watch, window, cx)
                    }),
                ))
                .child(button(
                    "dismiss-github-failed-check",
                    "Dismiss",
                    enabled,
                    colors,
                    cx.listener(|shell, _, _, cx| {
                        if let Some((_, watch)) =
                            shell.github_notifications.pending.first().cloned()
                        {
                            shell.dismiss_check_notices(|saved| saved == &watch, cx);
                        }
                        cx.notify();
                    }),
                ))
                .into_any_element(),
        )
    }
}
