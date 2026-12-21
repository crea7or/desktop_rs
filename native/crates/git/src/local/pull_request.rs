use super::{Result, arguments, checked, sync::transport_failure};
use crate::Git;
use desktop_core::{
    CancelToken, GitHubPruneCandidate, GitHubRemote, PullCheckout, RemoteInventory, Status,
    SyncKind, Worktree,
};
use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

impl Git {
    pub fn github_prune_candidates(
        &self,
        worktree: &Worktree,
        remote: &GitHubRemote,
        now: SystemTime,
        cancel: &CancelToken,
    ) -> Result<Vec<GitHubPruneCandidate>> {
        let inventory = self.collaboration_remotes(worktree, cancel)?;
        let remote_config = inventory
            .remotes
            .iter()
            .find(|entry| entry.name == remote.name && entry.fetch_urls == [remote.address.clone()])
            .ok_or("The GitHub remote changed. Refresh before reviewing branches.")?;
        let default = remote_config
            .default_branch
            .as_deref()
            .ok_or("Fetch the remote and configure its default tracking branch first.")?;
        let base_ref = format!("refs/remotes/{}/{default}", remote.name);
        let refs = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let Some(base) = refs
            .iter()
            .find(|row| row.name == base_ref && row.symbolic_target.is_none())
        else {
            return Err(
                "The GitHub default branch has no tracking tip. Fetch before reviewing branches."
                    .into(),
            );
        };
        let merged = format!("--merged={}", base.object.as_str());
        let output = self.read(&worktree.root, "merged local branches", &[
            "for-each-ref", &merged, "--format=%(refname)%09%(objectname)%09%(upstream:remotename)%09%(upstream:remoteref)%09%(upstream)%09%(committerdate:unix)", "refs/heads/",
        ], cancel).map_err(|error| error.to_string())?;
        let text = std::str::from_utf8(&output)
            .map_err(|_| "Git returned unsupported local branch names.")?;
        let cutoff = now
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "The current date is unavailable.")?
            .saturating_sub(Duration::from_secs(14 * 24 * 60 * 60))
            .as_secs();
        let since = format!("--since=@{cutoff}");
        let mut protected = HashSet::<String>::new();
        for entry in self.list_worktrees(worktree, cancel)? {
            protected.extend(entry.branch);
            if !entry.available {
                return Err(
                    "Bring all linked worktrees online before reviewing branches to prune.".into(),
                );
            }
            if entry.head.is_none() {
                continue;
            }
            let output = self
                .read(
                    &entry.path,
                    "recent branch checkouts",
                    &["reflog", "show", &since, "--format=%gs", "HEAD"],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            let history = std::str::from_utf8(&output)
                .map_err(|_| "The Git reflog contains unsupported branch names.")?;
            for line in history.lines() {
                if let Some((from, to)) = line
                    .strip_prefix("checkout: moving from ")
                    .and_then(|line| line.split_once(" to "))
                {
                    protected.extend([from.to_owned(), to.to_owned()]);
                }
            }
        }
        let contains_ref = refs
            .iter()
            .map(|row| row.name.as_str())
            .collect::<HashSet<_>>();
        let reserved = [
            "HEAD",
            "main",
            "master",
            "gh-pages",
            "develop",
            "dev",
            "development",
            "trunk",
            "devel",
            "release",
            default,
        ];
        let mut candidates = Vec::new();
        for line in text.lines() {
            let fields: Vec<_> = line.split('\t').collect();
            let [reference, object, upstream, tracked, mapped, committed] = fields.as_slice()
            else {
                return Err("Git returned an incomplete branch review record.".into());
            };
            let Some(name) = reference.strip_prefix("refs/heads/") else {
                continue;
            };
            if reserved
                .iter()
                .any(|reserved| name.eq_ignore_ascii_case(reserved))
                || protected.contains(name)
                || *upstream != remote.name
                || !committed.parse::<u64>().is_ok_and(|time| time < cutoff)
            {
                continue;
            }
            let Some(tracking) = tracked
                .strip_prefix("refs/heads/")
                .filter(|branch| !branch.is_empty())
            else {
                continue;
            };
            let tracking = format!("refs/remotes/{}/{tracking}", remote.name);
            if *mapped == tracking && !contains_ref.contains(tracking.as_str()) {
                let Some(row) = refs.iter().find(|row| {
                    row.name == *reference
                        && row.object.as_str() == *object
                        && row.symbolic_target.is_none()
                }) else {
                    continue;
                };
                candidates.push(GitHubPruneCandidate {
                    branch: name.into(),
                    tip: row.object.clone(),
                    base: base_ref.clone(),
                    base_tip: base.object.clone(),
                    missing_upstream: tracking,
                });
            }
        }
        Ok(candidates)
    }

    pub fn prune_reviewed_github_branch(
        &self,
        worktree: &Worktree,
        remote: &GitHubRemote,
        reviewed: &GitHubPruneCandidate,
        now: SystemTime,
        cancel: &CancelToken,
    ) -> Result<()> {
        if !self
            .github_prune_candidates(worktree, remote, now, cancel)?
            .contains(reviewed)
        {
            return Err("The branch, default tip or upstream changed, or a linked worktree now protects it. Review cleanup again.".into());
        }
        let prefix = format!("refs/remotes/{}/", remote.name);
        let base = reviewed
            .base
            .strip_prefix(&prefix)
            .ok_or("The reviewed default branch route is invalid.")?;
        let upstream = reviewed
            .missing_upstream
            .strip_prefix(&prefix)
            .ok_or("The reviewed upstream route is invalid.")?;
        let peer = self.sync_peer(worktree, &remote.name, SyncKind::Fetch, cancel)?;
        if !peer.is_online() || peer.display() != remote.address {
            return Err("The reviewed GitHub route changed. Review cleanup again.".into());
        }
        if self
            .peer_tip(
                worktree,
                (&peer, Some(&remote.name)),
                &format!("refs/heads/{base}"),
                cancel,
            )?
            .as_ref()
            != Some(&reviewed.base_tip)
            || self
                .peer_tip(
                    worktree,
                    (&peer, Some(&remote.name)),
                    &format!("refs/heads/{upstream}"),
                    cancel,
                )?
                .is_some()
        {
            return Err("The remote default tip moved or the upstream was restored. Fetch and review cleanup again.".into());
        }
        if !self
            .github_prune_candidates(worktree, remote, now, cancel)?
            .contains(reviewed)
        {
            return Err("The local cleanup candidate changed while checking the remote. Review cleanup again.".into());
        }
        // Git performs its own final linked-worktree and merged-branch checks and cleans up branch config.
        let output = self.local_command(
            &worktree.root,
            &arguments(&["branch", "--delete", "--", &reviewed.branch]),
            None,
            None,
            cancel,
        )?;
        if !output.status.success() {
            return Err("Git refused deletion. If the branch is merged into the default branch, switch to the default branch and review cleanup again.".into());
        }
        Ok(())
    }
    pub fn collaboration_remotes(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<RemoteInventory> {
        let mut inventory = self
            .remote_inventory(worktree, cancel)
            .map_err(|error| error.to_string())?;
        inventory.remotes.retain_mut(|remote| {
            if remote.fetch_urls.len() != 1 {
                return false;
            }
            let Ok(peer) = self.sync_peer(worktree, &remote.name, SyncKind::Fetch, cancel) else {
                return false;
            };
            if !peer.is_online() {
                return false;
            }
            remote.fetch_urls = vec![peer.display().into_owned()];
            remote.push_urls.clear();
            true
        });
        if cancel.is_cancelled() {
            return Err("GitHub remote association was cancelled.".into());
        }
        Ok(inventory)
    }

    pub(super) fn checkout_pull_request(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &PullCheckout,
        cancel: &CancelToken,
    ) -> Result<String> {
        if review.number == 0 || review.remote.name.is_empty() || !expected.changes.is_empty() {
            return Err(
                "Choose a pull request in a clean worktree. Commit or stash your changes first."
                    .into(),
            );
        }
        let original = expected
            .head
            .as_ref()
            .ok_or("Check out a branch with a commit first.")?;
        let remote = review.remote.name.as_str();
        let has_single_url = || {
            self.remote_inventory(worktree, cancel).is_ok_and(|config| {
                config
                    .remotes
                    .iter()
                    .any(|candidate| candidate.name == remote && candidate.fetch_urls.len() == 1)
            })
        };
        let peer = self.sync_peer(worktree, remote, SyncKind::Fetch, cancel)?;
        if !has_single_url() || peer.display() != review.remote.address.as_str() {
            return Err("The pull request's remote changed. Refresh before checking out.".into());
        }
        let source = format!("refs/pull/{}/head", review.number);
        let target = (&peer, Some(remote));
        if self.peer_tip(worktree, target, &source, cancel)?.as_ref() != Some(&review.tip) {
            return Err(
                "The pull request head moved or was removed. Refresh before checking out.".into(),
            );
        }
        let name = format!("pr/{}", review.number);
        let reference = format!("refs/heads/{name}");
        let find = || {
            self.refs(worktree, cancel)
                .map(|refs| refs.into_iter().find(|row| row.name == reference))
                .map_err(|error| error.to_string())
        };
        let existing = find()?;
        if let Some(branch) = &existing {
            if expected.branch.as_deref() == Some(&name) && branch.object == review.tip {
                return Ok(format!(
                    "Pull request #{} is already checked out.",
                    review.number
                ));
            }
            if branch.object != review.tip
                || branch.worktree.is_some()
                || branch.symbolic_target.is_some()
            {
                return Err(format!(
                    "Local branch {name} already exists at another tip or is in use. Rename it or choose another worktree."
                ));
            }
        }
        let result = self.transport_command(
            &worktree.root,
            target,
            &arguments(&[
                "fetch",
                "--no-tags",
                "--no-prune",
                "--no-prune-tags",
                "--no-recurse-submodules",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--refmap=",
                "--stdin",
            ]),
            &[],
            Some(format!("{source}\n").into_bytes()),
            cancel,
        )?;
        if !result.status.success() {
            return Err(transport_failure(
                &result,
                "Could not fetch the pull request head.",
            ));
        }
        if self.peer_tip(worktree, target, &source, cancel)?.as_ref() != Some(&review.tip)
            || self.sync_peer(worktree, remote, SyncKind::Fetch, cancel)? != peer
            || !has_single_url()
            || find()? != existing
        {
            return Err("The pull request head, remote, or local branch changed during fetch. Refresh to retry.".into());
        }
        self.expect_local(worktree, expected, cancel)?;
        self.check_checkout_filters(worktree, original, &review.tip, false, cancel)?;
        let args = if existing.is_some() {
            arguments(&[
                "switch",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                "--no-guess",
                "--",
                &name,
            ])
        } else {
            arguments(&[
                "switch",
                "--no-overwrite-ignore",
                "--no-recurse-submodules",
                "--no-track",
                "-c",
                &name,
                review.tip.as_str(),
            ])
        };
        self.local_command(&worktree.root, &args, None, None, cancel)
            .and_then(checked)?;
        let after = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if after.branch.as_deref() != Some(&name) || after.head.as_ref() != Some(&review.tip) {
            return Err("The local branch changed during checkout. Inspect the current worktree before continuing.".into());
        }
        Ok(format!(
            "Checked out pull request #{} as {name}.",
            review.number
        ))
    }
}
