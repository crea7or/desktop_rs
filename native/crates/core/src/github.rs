use crate::{CancelToken, ObjectId};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GitHubRepository {
    pub origin: String,
    pub owner: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubLink {
    pub repository: GitHubRepository,
    pub pull: Option<u64>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
}

impl GitHubLink {
    pub fn valid_target(&self) -> bool {
        self.pull != Some(0)
            && self.branch.as_deref().is_none_or(|branch| {
                branch.len() <= 512
                    && !branch.starts_with('-')
                    && !branch.ends_with('.')
                    && !branch.contains("..")
                    && !branch.contains("@{")
                    && branch != "@"
                    && !branch
                        .chars()
                        .any(|c| c.is_control() || c.is_whitespace() || "~^:?*[\\".contains(c))
                    && branch.split('/').all(|part| {
                        !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock")
                    })
                    && self
                        .pull
                        .is_none_or(|number| branch == format!("pr/{number}"))
            })
            && self.file.as_deref().is_none_or(|file| {
                file.len() <= 2048
                    && !file
                        .chars()
                        .any(|c| c.is_control() || "\\:<>|?*\"".contains(c))
                    && file.split('/').all(|part| {
                        !part.is_empty()
                            && part != "."
                            && part != ".."
                            && !part.eq_ignore_ascii_case(".git")
                            && !part.ends_with(['.', ' '])
                    })
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRemote {
    pub name: String,
    pub address: String,
    pub repository: GitHubRepository,
}

pub struct GitHubRepositoryInfo {
    pub default_branch: String,
    pub parent: Option<GitHubRemote>,
    pub rules: Result<Vec<String>, String>,
}

pub struct GitHubContributor {
    pub login: String,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub coauthor: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubPruneReport {
    pub common_identity: [u8; 16],
    pub checked_unix: u64,
    pub candidates: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPruneCandidate {
    pub branch: String,
    pub tip: ObjectId,
    pub base: String,
    pub base_tip: ObjectId,
    pub missing_upstream: String,
}

impl GitHubPruneReport {
    pub fn due(&self, now: u64) -> bool {
        now < self.checked_unix || now.saturating_sub(self.checked_unix) >= 24 * 60 * 60
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GitHubAccount {
    pub origin: String,
    pub id: u64,
    pub login: String,
}

impl GitHubAccount {
    pub fn same_identity(&self, other: &Self) -> bool {
        self.origin == other.origin && self.id == other.id
    }
}

pub struct SavedGitHubAccount {
    pub account: GitHubAccount,
    pub expires_unix: Option<u64>,
}

pub trait GitHubVault: Send + Sync {
    fn restore(&self) -> Result<Vec<(SavedGitHubAccount, crate::Secret)>, String>;
    fn save(&self, entry: &SavedGitHubAccount, token: &crate::Secret) -> Result<(), String>;
    fn remove(&self, account: &GitHubAccount) -> Result<(), String>;
}

#[derive(Clone, Debug)]
pub struct GitHubSignIn {
    pub id: u64,
    pub code: String,
    pub verification: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPullHead {
    pub repository_id: Option<u64>,
    pub owner: Option<String>,
    pub name: Option<String>,
    pub branch: String,
    pub tip: ObjectId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub author_avatar: Option<String>,
    pub draft: bool,
    pub open: bool,
    /// When it was opened, as GitHub's ISO 8601 timestamp.
    pub created_at: Option<String>,
    pub base_repository_id: u64,
    pub base: String,
    pub base_tip: ObjectId,
    pub head: GitHubPullHead,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubWorkflowApproval {
    pub run: u64,
    pub attempt: u64,
    pub name: String,
}

/// The combined state Desktop shows beside a pull request: a dot while checks run, a cross
/// when one failed, and a check mark when all passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckSummary {
    Pending,
    Failure,
    Success,
}

impl CheckSummary {
    /// `None` when there are no checks. Status values are GitHub's check run conclusions
    /// and statuses.
    pub fn of(checks: &[GitHubCheck]) -> Option<Self> {
        if checks.is_empty() {
            return None;
        }
        let any = |values: &[&str]| {
            checks
                .iter()
                .any(|check| values.contains(&check.status.to_ascii_lowercase().as_str()))
        };
        Some(
            if any(&[
                "failure",
                "timed_out",
                "cancelled",
                "action_required",
                "startup_failure",
                "error",
            ]) {
                Self::Failure
            } else if any(&["queued", "in_progress", "pending", "requested", "waiting"]) {
                Self::Pending
            } else {
                Self::Success
            },
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubCheck {
    pub name: String,
    pub status: String,
    pub target: Option<GitHubCheckTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GitHubCheckTarget {
    pub repository: GitHubRepository,
    pub check: u64,
    pub suite: u64,
    pub actions: bool,
}

impl GitHubCheck {
    pub fn failed(&self) -> bool {
        matches!(
            self.status.as_str(),
            "failure" | "timed_out" | "startup_failure" | "action_required"
        )
    }
}

#[derive(Default)]
pub struct GitHubFailureHistory {
    tip: Option<ObjectId>,
    failed: std::collections::HashSet<GitHubCheckTarget>,
}

impl GitHubFailureHistory {
    pub fn observe(&mut self, tip: ObjectId, checks: &[GitHubCheck]) -> bool {
        let failed = checks
            .iter()
            .filter(|check| check.failed())
            .filter_map(|check| check.target.clone());
        if self.tip.as_ref() != Some(&tip) {
            let initialized = self.tip.is_some();
            self.tip = Some(tip);
            self.failed = failed.collect();
            return initialized && !self.failed.is_empty();
        }
        let mut changed = false;
        for check in failed {
            changed |= self.failed.insert(check);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn check_summary_follows_desktops_ci_status() {
        let check = |status: &str| GitHubCheck {
            name: "build".into(),
            status: status.into(),
            target: None,
        };
        assert_eq!(CheckSummary::of(&[]), None);
        assert_eq!(
            CheckSummary::of(&[check("success"), check("skipped"), check("neutral")]),
            Some(CheckSummary::Success)
        );
        assert_eq!(
            CheckSummary::of(&[check("success"), check("in_progress")]),
            Some(CheckSummary::Pending)
        );
        assert_eq!(
            CheckSummary::of(&[check("in_progress"), check("failure")]),
            Some(CheckSummary::Failure)
        );
    }

    use super::*;

    #[test]
    fn pruning_report_is_due_after_twenty_four_hours_or_clock_rollback() {
        let report = GitHubPruneReport {
            common_identity: [1; 16],
            checked_unix: 90_000,
            candidates: 0,
        };
        assert!(!report.due(90_000 + 86_399));
        assert!(report.due(90_000 + 86_400));
        assert!(report.due(89_999));
    }

    #[test]
    fn check_notifications_baseline_and_deduplicate_per_run_and_tip() {
        let sha = |char: char| {
            ObjectId::parse(
                char.to_string().repeat(40).as_bytes(),
                crate::ObjectFormat::Sha1,
            )
            .unwrap()
        };
        let check = |id, status: &str| GitHubCheck {
            name: "Compile".into(),
            status: status.into(),
            target: Some(GitHubCheckTarget {
                repository: GitHubRepository {
                    origin: "https://example.invalid".into(),
                    owner: "org".into(),
                    name: "repo".into(),
                },
                check: id,
                suite: 1,
                actions: true,
            }),
        };
        let mut history = GitHubFailureHistory::default();
        assert!(!history.observe(sha('a'), &[check(1, "failure")]));
        assert!(!history.observe(sha('a'), &[check(1, "failure"), check(2, "in_progress")]));
        assert!(history.observe(sha('a'), &[check(1, "failure"), check(2, "timed_out")]));
        assert!(!history.observe(sha('a'), &[check(1, "failure"), check(2, "timed_out")]));
        assert!(history.observe(sha('b'), &[check(1, "failure")]));
        assert!(!history.observe(sha('b'), &[check(1, "failure")]));
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitHubCheckWatch {
    pub worktree: RepositoryId,
    pub repository: GitHubRepository,
    pub pull: u64,
    pub account: GitHubAccount,
}

impl PartialEq for GitHubCheckWatch {
    fn eq(&self, other: &Self) -> bool {
        self.worktree == other.worktree
            && self.repository == other.repository
            && self.pull == other.pull
            && self.account.same_identity(&other.account)
    }
}

impl Eq for GitHubCheckWatch {}

use crate::RepositoryId;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubTutorial {
    pub worktree: RepositoryId,
    pub account: Option<GitHubAccount>,
    pub destination: Option<GitHubRepository>,
    pub publication_name: Option<String>,
    pub address: Option<String>,
    pub base_branch: Option<String>,
    pub base_tip: Option<String>,
    pub feature_branch: Option<String>,
    pub commit_email: Option<String>,
    pub edited_readme: bool,
    pub paused: bool,
    pub completed_pull: Option<u64>,
}

impl GitHubTutorial {
    pub fn new(worktree: RepositoryId) -> Self {
        Self {
            worktree,
            account: None,
            destination: None,
            publication_name: None,
            address: None,
            base_branch: None,
            base_tip: None,
            feature_branch: None,
            commit_email: None,
            edited_readme: false,
            paused: false,
            completed_pull: None,
        }
    }

    pub fn owns(&self, account: &GitHubAccount) -> bool {
        self.account
            .as_ref()
            .is_some_and(|bound| bound.same_identity(account))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubIssue {
    pub number: u64,
    pub title: String,
    pub author: String,
    pub author_avatar: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPullCommit {
    pub tip: ObjectId,
    pub subject: String,
    pub author: Option<String>,
    pub author_avatar: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubPullDetails {
    pub pull: GitHubPullRequest,
    pub description: String,
    pub commits: Vec<GitHubPullCommit>,
    pub files: Vec<(String, String)>,
    pub checks: Result<Vec<GitHubCheck>, String>,
    pub checks_note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullCheckout {
    pub remote: GitHubRemote,
    pub number: u64,
    pub tip: ObjectId,
    pub account: Option<GitHubAccount>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubComparison {
    pub base: String,
    pub head: String,
    pub base_tip: ObjectId,
    pub head_tip: ObjectId,
    pub ahead: u64,
    pub behind: u64,
    pub commits: Vec<(ObjectId, String)>,
    pub files: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubCloneTarget {
    pub repository: GitHubRepository,
    pub address: String,
    pub default_branch: String,
    pub private: bool,
}

pub struct GitHubPublication {
    pub owner: String,
    pub name: String,
    pub private: bool,
    pub organization: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitHubPage<'a> {
    Repository,
    Pull(u64),
    NewIssue,
    Issue(u64),
    Profile(&'a str),
    Actions,
    Branch(&'a str),
    Commit(&'a ObjectId),
    File(&'a ObjectId, &'a str),
    Compare { base: &'a str, head: &'a str },
}

pub trait GitHubService: Send + Sync {
    fn origins(&self) -> Vec<String>;
    fn avatar(&self, origin: &str, source: &str, cancel: &CancelToken) -> Result<Vec<u8>, String>;
    fn classic_branch_protection(
        &self,
        repository: &GitHubRepository,
        branch: &str,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<String>>, String>;
    fn pending_fork_workflows(
        &self,
        watch: &GitHubCheckWatch,
        pull: &GitHubPullRequest,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubWorkflowApproval>, String>;
    fn approve_fork_workflow(
        &self,
        watch: &GitHubCheckWatch,
        pull: &GitHubPullRequest,
        run: &GitHubWorkflowApproval,
        cancel: &CancelToken,
    ) -> Result<(), String>;
    fn contributors(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubContributor>, String>;
    fn repository_info(
        &self,
        repository: &GitHubRepository,
        branch: Option<&str>,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubRepositoryInfo, String>;
    fn verified_commit_identity(
        &self,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<crate::IdentityPerson, String>;
    fn git_credential(
        &self,
        repository: &GitHubRepository,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<crate::Credential, String>;
    fn watched_checks(
        &self,
        watch: &GitHubCheckWatch,
        cancel: &CancelToken,
    ) -> Result<Option<(ObjectId, Vec<GitHubCheck>)>, String>;

    fn rerun_check(
        &self,
        watch: &GitHubCheckWatch,
        tip: &ObjectId,
        check: &GitHubCheckTarget,
        cancel: &CancelToken,
    ) -> Result<(), String>;
    fn list_issues(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubIssue>, String>;
    fn identify_remote(&self, name: &str, address: &str) -> Option<GitHubRemote>;

    fn list_pulls(
        &self,
        repository: &GitHubRepository,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubPullRequest>, String>;

    fn pull_details(
        &self,
        repository: &GitHubRepository,
        number: u64,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubPullDetails, String>;

    /// The check runs for a pull request's head, as shown beside it in the list.
    fn pull_check_runs(
        &self,
        _repository: &GitHubRepository,
        _pull: &GitHubPullRequest,
        _account: Option<&GitHubAccount>,
        _cancel: &CancelToken,
    ) -> Result<Vec<GitHubCheck>, String> {
        Err("Check runs are unavailable.".into())
    }

    fn read_pull(
        &self,
        repository: &GitHubRepository,
        number: u64,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubPullRequest, String>;

    fn page(&self, repository: &GitHubRepository, page: GitHubPage<'_>) -> Option<String>;

    fn compare(
        &self,
        repository: &GitHubRepository,
        base: Option<&str>,
        head: &str,
        account: Option<&GitHubAccount>,
        cancel: &CancelToken,
    ) -> Result<GitHubComparison, String>;

    fn accounts(&self, origin: &str) -> Vec<GitHubAccount>;

    fn cloneable_repositories(
        &self,
        account: &GitHubAccount,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubCloneTarget>, String>;

    fn publish_repository(
        &self,
        account: &GitHubAccount,
        draft: &GitHubPublication,
        reconnect: bool,
        cancel: &CancelToken,
    ) -> Result<GitHubCloneTarget, String>;

    fn sign_in_available(&self, origin: &str) -> bool;

    fn begin_sign_in(&self, origin: &str, cancel: &CancelToken) -> Result<GitHubSignIn, String>;

    fn finish_sign_in(&self, id: u64, cancel: &CancelToken) -> Result<GitHubAccount, String>;

    fn cancel_sign_in(&self, id: u64);

    fn sign_out(&self, account: &GitHubAccount) -> Result<(), String>;
}
