use super::{Check, Checks, GitHub, http::Request, short_text, version};
use desktop_core::{
    CancelToken, GitHubAccount, GitHubCheck, GitHubCheckTarget, GitHubCheckWatch,
    GitHubPullRequest, GitHubRepository, GitHubService, ObjectId,
};
use serde::Deserialize;
use std::time::{Duration, Instant};

fn head_source(
    repository: &GitHubRepository,
    pull: &GitHubPullRequest,
) -> Option<GitHubRepository> {
    let (owner, name) = pull.head.owner.as_ref().zip(pull.head.name.as_ref())?;
    (pull.head.repository_id? != pull.base_repository_id).then(|| GitHubRepository {
        origin: repository.origin.clone(),
        owner: owner.to_ascii_lowercase(),
        name: name.to_ascii_lowercase(),
    })
}

impl GitHub {
    pub(crate) fn pull_checks(
        &self,
        repository: &GitHubRepository,
        pull: &GitHubPullRequest,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> (Result<Vec<GitHubCheck>, String>, Option<String>) {
        let read = |source: &GitHubRepository| {
            let path = self.api(source, &["commits", pull.head.tip.as_str(), "check-runs"])?;
            let mut seen = std::collections::HashSet::new();
            self.pages::<Check, Checks>(path, account, cancel)
                .map(|checks| {
                    checks
                        .into_iter()
                        .filter(|check| check.id.is_none_or(|id| seen.insert(id)))
                        .map(|check| {
                            let name = short_text(&check.name);
                            let name = if source == repository {
                                name
                            } else {
                                format!("{}/{} · {name}", source.owner, source.name)
                            };
                            let target = check.target(source, &pull.head.tip);
                            GitHubCheck {
                                name,
                                status: short_text(&check.conclusion.unwrap_or(check.status)),
                                target,
                            }
                        })
                        .collect::<Vec<_>>()
                })
        };
        let base = read(repository);
        let Some(source) = head_source(repository, pull) else {
            return (base, None);
        };
        match (base, read(&source)) {
            (Ok(mut base), Ok(fork)) => {
                base.extend(fork);
                (Ok(base), None)
            }
            (Ok(base), Err(error)) => (Ok(base), Some(format!("Fork checks unavailable. {error}"))),
            (Err(error), Ok(fork)) => (
                Ok(fork),
                Some(format!("Base repository checks unavailable. {error}")),
            ),
            (Err(error), Err(_)) => (Err(error), None),
        }
    }

    pub(crate) fn watch_checks(
        &self,
        watch: &GitHubCheckWatch,
        cancel: &CancelToken,
    ) -> Result<Option<(ObjectId, Vec<GitHubCheck>)>, String> {
        let pull = self.read_pull(&watch.repository, watch.pull, Some(&watch.account), cancel)?;
        if !pull.open {
            return Ok(None);
        }
        let (checks, note) =
            self.pull_checks(&watch.repository, &pull, Some(&watch.account), cancel);
        if let Some(note) = note {
            return Err(note);
        }
        let current =
            self.read_pull(&watch.repository, watch.pull, Some(&watch.account), cancel)?;
        if !current.open {
            return Ok(None);
        }
        if current.head != pull.head {
            return Err("The pull request head changed while loading checks.".into());
        }
        Ok(Some((pull.head.tip, checks?)))
    }

    pub(crate) fn rerun(
        &self,
        watch: &GitHubCheckWatch,
        tip: &ObjectId,
        target: &GitHubCheckTarget,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        let account = &watch.account;
        let pull = self.read_pull(&watch.repository, watch.pull, Some(account), cancel)?;
        let allowed = pull.open
            && &pull.head.tip == tip
            && (target.repository == watch.repository
                || head_source(&watch.repository, &pull).as_ref() == Some(&target.repository));
        if !allowed {
            return Err(
                "The pull request or the selected check's repository changed. Refresh the checks."
                    .into(),
            );
        }
        let repository: Permission =
            self.json(&self.api(&target.repository, &[])?, Some(account), cancel)?;
        if !repository.permissions.is_some_and(|value| value.push) {
            return Err(
                "The selected GitHub account lacks write permission for this check's repository."
                    .into(),
            );
        }
        let mut latest = self.api(&target.repository, &["commits", tip.as_str(), "check-runs"])?;
        latest.query_pairs_mut().append_pair("filter", "latest");
        let still_failed = self
            .pages::<Check, Checks>(latest, Some(account), cancel)?
            .iter()
            .any(|check| {
                check.target(&target.repository, tip).as_ref() == Some(target)
                    && check.status == "completed"
                    && matches!(
                        check.conclusion.as_deref(),
                        Some("failure" | "timed_out" | "startup_failure")
                    )
            });
        if !still_failed {
            return Err(
                "The selected check is no longer eligible for a rerun. Refresh the checks.".into(),
            );
        }
        let suite = target.suite.to_string();
        let (endpoint, expected) = if target.actions {
            let mut url = self.api(&target.repository, &["actions", "runs"])?;
            url.query_pairs_mut()
                .append_pair("check_suite_id", &suite)
                .append_pair("head_sha", tip.as_str());
            let mut runs = self
                .pages::<WorkflowRun, WorkflowRuns>(url, Some(account), cancel)?
                .into_iter()
                .filter(|run| {
                    run.id > 0
                        && run.check_suite_id == target.suite
                        && run.head_sha == tip.as_str()
                        && run.status == "completed"
                        && matches!(
                            run.conclusion.as_deref(),
                            Some("failure" | "timed_out" | "startup_failure")
                        )
                });
            let run = runs
                .next()
                .ok_or("No completed failed workflow matches the reviewed check.")?;
            if runs.next().is_some() {
                return Err(
                    "More than one workflow matches this check. Review it in the browser.".into(),
                );
            }
            (
                self.api(
                    &target.repository,
                    &["actions", "runs", &run.id.to_string(), "rerun-failed-jobs"],
                )?,
                201,
            )
        } else {
            let row: Suite = self.json(
                &self.api(&target.repository, &["check-suites", &suite])?,
                Some(account),
                cancel,
            )?;
            if row.id != target.suite
                || row.head_sha != tip.as_str()
                || !row.rerequestable.unwrap_or(false)
            {
                return Err("This check provider has not offered a native rerun for the reviewed check suite.".into());
            }
            (
                self.api(&target.repository, &["check-suites", &suite, "rerequest"])?,
                201,
            )
        };
        let current = self.read_pull(&watch.repository, watch.pull, Some(account), cancel)?;
        if !current.open || current.head != pull.head || cancel.is_cancelled() {
            return Err("The pull request changed before the rerun. Refresh the checks.".into());
        }
        let access = self.access_token(&endpoint, account, cancel)?;
        let mut key = target.clone();
        key.check = 0; // Different failed checks can share one suite and one workflow run.
        let now = Instant::now();
        {
            let mut reruns = self
                .reruns
                .lock()
                .map_err(|_| "Check reruns are unavailable.")?;
            reruns.retain(|_, until| *until > now);
            if reruns.contains_key(&key) {
                return Err(
                    "A rerun was already requested. Refresh its status before trying again.".into(),
                );
            }
            reruns.insert(key.clone(), now + Duration::from_secs(90));
        }
        let response = self
            .curl
            .send(
                Request {
                    url: &endpoint,
                    version: Some(version(&endpoint)),
                    token: Some(std::str::from_utf8(access.bytes()).expect("ASCII token")),
                    etag: None,
                    form: None,
                    json: Some("{}"),
                },
                cancel,
            )
            .map_err(|_| {
                "GitHub did not confirm the rerun. Refresh its status before trying again."
                    .to_owned()
            })?;
        if !self
            .current_access(&endpoint, account)?
            .same_session(&access)
        {
            return Err(
                "The GitHub account changed while requesting the rerun. Refresh its status.".into(),
            );
        }
        match response.status {
            status if status == expected => Ok(()),
            401 | 403 | 404 | 422 => {
                if let Ok(mut reruns) = self.reruns.lock() {
                    reruns.remove(&key);
                }
                Err("GitHub refused the check rerun. Check the account's permissions and the workflow's current status.".into())
            }
            _ => Err(
                "GitHub did not confirm the rerun. Refresh its status before trying again.".into(),
            ),
        }
    }
}

impl Check {
    fn target(&self, repository: &GitHubRepository, tip: &ObjectId) -> Option<GitHubCheckTarget> {
        if self.head_sha.as_deref()? != tip.as_str() {
            return None;
        }
        Some(GitHubCheckTarget {
            repository: repository.clone(),
            check: self.id.filter(|id| *id > 0)?,
            suite: self
                .check_suite
                .as_ref()
                .map(|suite| suite.id)
                .filter(|id| *id > 0)?,
            actions: self
                .app
                .as_ref()
                .is_some_and(|app| app.slug.as_deref() == Some("github-actions")),
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct Permission {
    pub(crate) permissions: Option<PushPermission>,
}
#[derive(Deserialize)]
pub(crate) struct PushPermission {
    pub(crate) push: bool,
}
#[derive(Deserialize)]
struct Suite {
    id: u64,
    head_sha: String,
    rerequestable: Option<bool>,
}
#[derive(Deserialize)]
struct WorkflowRun {
    id: u64,
    check_suite_id: u64,
    head_sha: String,
    status: String,
    conclusion: Option<String>,
}
#[derive(Deserialize)]
struct WorkflowRuns {
    workflow_runs: Vec<WorkflowRun>,
}
impl IntoIterator for WorkflowRuns {
    type Item = WorkflowRun;
    type IntoIter = std::vec::IntoIter<WorkflowRun>;
    fn into_iter(self) -> Self::IntoIter {
        self.workflow_runs.into_iter()
    }
}
