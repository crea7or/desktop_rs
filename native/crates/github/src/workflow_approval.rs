use super::{checks::Permission, *};
use desktop_core::{GitHubCheckWatch, GitHubWorkflowApproval};
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct RepoId {
    id: u64,
}

#[derive(Deserialize)]
struct PullNumber {
    number: u64,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    run_attempt: u64,
    name: String,
    event: String,
    status: String,
    conclusion: Option<String>,
    repository: RepoId,
    head_repository: Option<RepoId>,
    head_branch: Option<String>,
    head_sha: String,
    #[serde(default)]
    pull_requests: Vec<PullNumber>,
}

#[derive(Deserialize)]
struct Runs {
    workflow_runs: Vec<Run>,
}

impl IntoIterator for Runs {
    type Item = Run;
    type IntoIter = std::vec::IntoIter<Run>;
    fn into_iter(self) -> Self::IntoIter {
        self.workflow_runs.into_iter()
    }
}

impl GitHub {
    pub(crate) fn fork_workflows(
        &self,
        watch: &GitHubCheckWatch,
        reviewed: &GitHubPullRequest,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubWorkflowApproval>, String> {
        let repository = &watch.repository;
        let account = Some(&watch.account);
        let pull = self.read_pull(repository, watch.pull, account, cancel)?;
        if !same_open_pull(&pull, reviewed) {
            return Err("The pull request changed. Refresh it before reviewing workflows.".into());
        }
        let head = pull
            .head
            .repository_id
            .filter(|id| *id != pull.base_repository_id)
            .ok_or("Workflow approval requires an open pull request from a fork.")?;
        let permission: Permission = self.json(&self.api(repository, &[])?, account, cancel)?;
        if !permission
            .permissions
            .is_some_and(|permission| permission.push)
        {
            return Err("The assigned account lacks write permission on the pull request's base repository.".into());
        }
        let mut endpoint = self.api(repository, &["actions", "runs"])?;
        endpoint
            .query_pairs_mut()
            .append_pair("event", "pull_request")
            .append_pair("head_sha", pull.head.tip.as_str());
        let rows = self.pages::<Run, Runs>(endpoint, account, cancel)?;
        let mut seen = HashSet::new();
        let eligible = rows
            .into_iter()
            .filter(|run| {
                run.id > 0
                    && run.run_attempt > 0
                    && run.event == "pull_request"
                    && run.repository.id == pull.base_repository_id
                    && run
                        .head_repository
                        .as_ref()
                        .is_some_and(|repo| repo.id == head)
                    && run.head_branch.as_deref() == Some(&pull.head.branch)
                    && run.head_sha == pull.head.tip.as_str()
                    && (run.status == "action_required"
                        || run.status == "completed"
                            && run.conclusion.as_deref() == Some("action_required"))
                    && (run.pull_requests.is_empty()
                        || run
                            .pull_requests
                            .iter()
                            .all(|entry| entry.number == pull.number))
                    && seen.insert(run.id)
            })
            .collect::<Vec<_>>();
        // GitHub can omit the pull_requests array for forks. Confirm that the
        // same source branch is not open against another base in this repository.
        let uniquely_linked = if eligible.iter().any(|run| run.pull_requests.is_empty()) {
            let owner = pull
                .head
                .owner
                .as_deref()
                .ok_or("The fork owner could not be verified.")?;
            let mut endpoint = self.api(repository, &["pulls"])?;
            endpoint
                .query_pairs_mut()
                .append_pair("state", "open")
                .append_pair("head", &format!("{owner}:{}", pull.head.branch));
            let mut matches = HashSet::new();
            for row in self.pages::<Pull, Vec<Pull>>(endpoint, account, cancel)? {
                let row = row.summary(repository)?;
                if row.open
                    && row.head.repository_id == Some(head)
                    && row.head.branch == pull.head.branch
                {
                    matches.insert(row.number);
                }
            }
            matches.len() == 1 && matches.contains(&pull.number)
        } else {
            false
        };
        let ready = eligible
            .into_iter()
            .filter(|run| !run.pull_requests.is_empty() || uniquely_linked)
            .map(|run| GitHubWorkflowApproval {
                run: run.id,
                attempt: run.run_attempt,
                name: short_text(&run.name),
            })
            .collect();
        if !same_open_pull(
            &self.read_pull(repository, watch.pull, account, cancel)?,
            &pull,
        ) {
            return Err(
                "The pull request changed while looking for workflows. Refresh it first.".into(),
            );
        }
        Ok(ready)
    }

    pub(crate) fn approve_workflow(
        &self,
        watch: &GitHubCheckWatch,
        reviewed: &GitHubPullRequest,
        run: &GitHubWorkflowApproval,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        let account = &watch.account;
        if !self.fork_workflows(watch, reviewed, cancel)?.contains(run) || cancel.is_cancelled() {
            return Err(
                "This exact workflow attempt is no longer waiting for fork approval.".into(),
            );
        }
        let endpoint = self.api(
            &watch.repository,
            &["actions", "runs", &run.run.to_string(), "approve"],
        )?;
        let access = self.access_token(&endpoint, account, cancel)?;
        let key = (watch.repository.clone(), run.run, run.attempt);
        let now = Instant::now();
        {
            let mut requests = self
                .approvals
                .lock()
                .map_err(|_| "Workflow approval is unavailable.")?;
            requests.retain(|_, until| *until > now);
            if requests.contains_key(&key) {
                return Err(
                    "Approval was already requested for this attempt. Refresh the workflow status."
                        .into(),
                );
            }
            requests.insert(key.clone(), now + Duration::from_secs(90));
        }
        let unconfirmed = || {
            "GitHub did not confirm approval. Refresh the workflow status before retrying."
                .to_owned()
        };
        let response = self
            .curl
            .send(
                Request {
                    url: &endpoint,
                    version: Some(version(&endpoint)),
                    token: Some(std::str::from_utf8(access.bytes()).expect("ASCII access token")),
                    etag: None,
                    form: None,
                    json: Some("{}"),
                },
                cancel,
            )
            .map_err(|_| unconfirmed())?;
        if !self
            .current_access(&endpoint, account)?
            .same_session(&access)
        {
            return Err(unconfirmed());
        }
        match response.status {
            201 => Ok(()),
            401 | 403 | 404 | 422 => {
                if let Ok(mut requests) = self.approvals.lock() {
                    requests.remove(&key);
                }
                Err("GitHub refused workflow approval. Refresh the run and check the account's Actions permissions.".into())
            }
            _ => Err(unconfirmed()),
        }
    }
}

fn same_open_pull(current: &GitHubPullRequest, reviewed: &GitHubPullRequest) -> bool {
    current.open
        && reviewed.open
        && current.number == reviewed.number
        && current.head == reviewed.head
        && current.base == reviewed.base
        && current.base_tip == reviewed.base_tip
        && current.base_repository_id == reviewed.base_repository_id
}
