use super::{Result, arguments, checked, sync::transport_failure};
use crate::Git;
use desktop_core::{
    CancelToken, LocalOutcome, Reference, RemoteRefEdit, RemoteRefReview, Status, SyncKind,
    Worktree,
};

impl Git {
    fn tracking_branch(
        &self,
        worktree: &Worktree,
        tracking: &Reference,
        cancel: &CancelToken,
    ) -> Result<(String, String)> {
        let name = tracking
            .name
            .strip_prefix("refs/remotes/")
            .filter(|_| tracking.symbolic_target.is_none())
            .ok_or("Choose a direct remote-tracking branch.")?;
        let inventory = self
            .remote_inventory(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let mut origins = inventory.remotes.iter().filter_map(|remote| {
            let branch = name.strip_prefix(&remote.name)?.strip_prefix('/')?;
            (branch != "HEAD").then_some((remote.name.as_str(), branch))
        });
        let (remote, branch) = origins
            .next()
            .filter(|_| origins.next().is_none())
            .ok_or("This tracking branch does not have a unique configured remote.")?;
        let standard = format!("+refs/heads/*:refs/remotes/{remote}/*");
        if self
            .sync_config(worktree, &format!("remote.{remote}.fetch"), true, cancel)?
            .as_deref()
            != Some(&standard)
        {
            return Err("Choose a tracking branch with the standard fetch mapping.".into());
        }
        if !self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?
            .contains(tracking)
        {
            return Err("The remote-tracking branch changed. Review the refreshed branch.".into());
        }
        Ok((remote.into(), branch.into()))
    }

    pub(super) fn restore_tracking(
        &self,
        worktree: &Worktree,
        expected: &Status,
        tracking: &Reference,
        checkout: bool,
        cancel: &CancelToken,
    ) -> Result<String> {
        let (_, target_branch) = self.tracking_branch(worktree, tracking, cancel)?;
        let call = |args: &[&str]| {
            self.local_command(&worktree.root, &arguments(args), None, None, cancel)
                .and_then(checked)
                .map(|_| ())
        };
        let local = if checkout {
            if !expected.changes.is_empty() {
                return Err("Commit or stash changes before checking out a remote branch.".into());
            }
            let old = expected
                .head
                .as_ref()
                .ok_or("Create an initial local commit first, or clone this branch directly.")?;
            self.check_pull_paths(worktree, old, &tracking.object, cancel)?;
            call(&[
                "switch",
                "--no-overwrite-ignore",
                "--no-track",
                "--no-recurse-submodules",
                "--create",
                &target_branch,
                "--",
                tracking.object.as_str(),
            ])?;
            let current = self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?;
            if current.branch.as_ref() != Some(&target_branch)
                || current.head.as_ref() != Some(&tracking.object)
            {
                return Err("The checkout outcome needs inspection. Review the current branch and worktree.".into());
            }
            &target_branch
        } else {
            expected
                .branch
                .as_ref()
                .ok_or("Switch to a local branch before assigning an upstream.")?
        };
        let update = || {
            self.tracking_branch(worktree, tracking, cancel)?;
            call(&["branch", "--set-upstream-to", &tracking.name, "--", local])?;
            let current = self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?;
            let upstream = tracking
                .name
                .strip_prefix("refs/remotes/")
                .unwrap_or(&tracking.name);
            if current.branch.as_ref() != Some(local)
                || current.upstream.as_deref() != Some(upstream)
            {
                return Err("Git could not verify the new tracking configuration.".into());
            }
            Ok(format!("{local} now tracks {upstream}."))
        };
        update().map_err(|error| {
            if checkout {
                format!("Checked out {local}. Its upstream needs inspection. {error}")
            } else {
                error
            }
        })
    }

    pub fn review_remote_ref(
        &self,
        worktree: &Worktree,
        edit: RemoteRefEdit,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<RemoteRefReview> {
        self.expect_local(worktree, expected, cancel)?;
        let inventory = self
            .remote_inventory(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let (remote, reference) = match &edit {
            RemoteRefEdit::DeleteBranch(branch) => {
                let (remote, target) = self.tracking_branch(worktree, branch, cancel)?;
                (remote, format!("refs/heads/{target}"))
            }
            RemoteRefEdit::PublishTag { tag, remote } => {
                if !tag.name.starts_with("refs/tags/")
                    || tag.symbolic_target.is_some()
                    || !self
                        .refs(worktree, cancel)
                        .map_err(|error| error.to_string())?
                        .contains(tag)
                {
                    return Err("The reviewed local tag is unavailable or changed.".into());
                }
                let remote = match remote {
                    Some(remote) => remote.clone(),
                    None => {
                        let branch_remote = match &expected.branch {
                            Some(branch) => self.sync_config(
                                worktree,
                                &format!("branch.{branch}.remote"),
                                false,
                                cancel,
                            )?,
                            None => None,
                        };
                        branch_remote
                            .filter(|remote| remote != ".")
                            .or_else(|| match inventory.remotes.as_slice() {
                                [entry] => Some(entry.name.clone()),
                                _ => None,
                            })
                            .ok_or(
                                "Configure a branch upstream to select a destination for this tag.",
                            )?
                    }
                };
                (remote, tag.name.clone())
            }
        };
        let peer = self.sync_peer(worktree, &remote, SyncKind::Push, cancel)?;
        if matches!(edit, RemoteRefEdit::DeleteBranch(_))
            && self.sync_peer(worktree, &remote, SyncKind::Fetch, cancel)? != peer
        {
            return Err(
                "Deleting a remote branch requires the same fetch and push endpoint.".into(),
            );
        }
        Ok(RemoteRefReview {
            edit,
            remote,
            peer,
            reference,
        })
    }

    pub(super) fn change_remote_ref(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &RemoteRefReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let apply = || -> Result<String> {
            if self.review_remote_ref(worktree, review.edit.clone(), expected, cancel)? != *review {
                return Err(
                    "The referenced branch, tag or endpoint changed. Review the action again."
                        .into(),
                );
            }
            let target = (&review.peer, Some(review.remote.as_str()));
            let observed = self.peer_tip(worktree, target, &review.reference, cancel)?;
            let (old, new) = match &review.edit {
                RemoteRefEdit::DeleteBranch(branch) => {
                    if observed.as_ref() != Some(&branch.object) {
                        return Err("The destination branch moved or is missing. Fetch before reviewing deletion again.".into());
                    }
                    (Some(&branch.object), None)
                }
                RemoteRefEdit::PublishTag { tag, .. } => {
                    if observed.as_ref() == Some(&tag.object) {
                        return Ok("This exact tag is already present on the remote.".into());
                    }
                    if observed.is_some() {
                        return Err(
                            "A different tag with this name already exists on the remote.".into(),
                        );
                    }
                    (None, Some(&tag.object))
                }
            };
            self.expect_local(worktree, expected, cancel)?;
            let mut args = arguments(&[
                "push",
                "--porcelain",
                "--no-follow-tags",
                "--no-mirror",
                "--recurse-submodules=no",
            ]);
            args.push(
                format!(
                    "--force-with-lease={}:{}",
                    review.reference,
                    old.map_or("", |tip| tip.as_str())
                )
                .into(),
            );
            let source = match &review.edit {
                RemoteRefEdit::DeleteBranch(_) => "",
                RemoteRefEdit::PublishTag { tag, .. } => tag.object.as_str(),
            };
            let refspec = format!("{source}:{}", review.reference).into();
            let result =
                self.transport_command(&worktree.root, target, &args, &[refspec], None, cancel);
            let verify = self.peer_tip(
                worktree,
                target,
                &review.reference,
                &cancel.for_verification(),
            );
            if verify.as_ref().is_ok_and(|tip| tip.as_ref() == new) {
                return Ok(match &review.edit {
                    RemoteRefEdit::DeleteBranch(_) => "The remote branch is absent. Fetch and prune to remove its cached tracking ref.",
                    RemoteRefEdit::PublishTag { .. } => "The remote contains the reviewed tag.",
                }.into());
            }
            match result {
                Ok(output)
                    if verify.as_ref().is_ok_and(|tip| tip.as_ref() == old)
                        && !output.status.success() =>
                {
                    Err(transport_failure(
                        &output,
                        "Git rejected the remote ref change. The destination tip is unchanged.",
                    ))
                }
                _ => Err("The remote ref outcome needs inspection. No retry was attempted.".into()),
            }
        };
        match apply() {
            Ok(message) => LocalOutcome::Applied(message),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }
}
