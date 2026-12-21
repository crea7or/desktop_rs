use super::*;

impl Git {
    pub fn review_cherry_pick_destination(
        &self,
        worktree: &Worktree,
        destination: &CherryPickDestination,
        commits: &[ObjectId],
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        let mut review =
            self.review_replay(worktree, ReplayKind::CherryPick, commits, expected, cancel)?;
        let refs = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let (branch, target) = match destination {
            CherryPickDestination::Existing(reference) => {
                let name = reference
                    .name
                    .strip_prefix("refs/heads/")
                    .filter(|name| !name.starts_with('-') && *name != "HEAD" && *name != "@")
                    .ok_or("Choose a local destination branch.")?;
                if !refs.contains(reference) || reference.symbolic_target.is_some() {
                    return Err("The destination branch changed. Choose it again.".into());
                }
                if name == review.branch && reference.object == review.head {
                    return Ok(review);
                }
                if reference.worktree.is_some() {
                    return Err("The destination branch is checked out in another worktree.".into());
                }
                (name, &reference.object)
            }
            CherryPickDestination::New { name, start } => {
                let full = format!("refs/heads/{name}");
                if name.is_empty()
                    || name.starts_with('-')
                    || name.starts_with("refs/")
                    || name == "HEAD"
                    || name == "@"
                    || refs.iter().any(|reference| reference.name == full)
                {
                    return Err("Enter a valid, unused local branch name.".into());
                }
                self.read(
                    &worktree.root,
                    "check destination branch name",
                    &["check-ref-format", &full],
                    cancel,
                )
                .map_err(|_| "Enter a valid local branch name.")?;
                self.commit_shape(worktree, start, cancel)?;
                (name.as_str(), start)
            }
        };
        self.check_pull_paths(worktree, &review.head, target, cancel)?;
        self.expect_local(worktree, expected, cancel)?;
        review.return_to = Some(BranchPosition {
            branch: review.branch,
            head: review.head,
        });
        review.branch = branch.to_owned();
        review.head = target.clone();
        Ok(review)
    }

    pub(in crate::local) fn run_cherry_pick_destination(
        &self,
        worktree: &Worktree,
        expected: &Status,
        destination: &CherryPickDestination,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_cherry_pick_destination(
            worktree,
            destination,
            &review.commits,
            expected,
            cancel,
        ) {
            Ok(current) if &current == review => {}
            Ok(_) => {
                return LocalOutcome::Refused(
                    "The reviewed cherry-pick destination changed.".into(),
                );
            }
            Err(message) => return LocalOutcome::Refused(message),
        }
        if review.return_to.is_none() {
            return self.run_replay(worktree, expected, review, cancel);
        }
        if let Err(message) = record_owner(worktree, review)
            .and_then(|()| self.expect_local(worktree, expected, cancel))
        {
            return LocalOutcome::Refused(message);
        }
        let result = match destination {
            CherryPickDestination::Existing(_) => {
                self.switch_replay_branch(worktree, &review.branch, None, cancel)
            }
            CherryPickDestination::New { start, .. } => {
                self.switch_replay_branch(worktree, &review.branch, Some(start), cancel)
            }
        };
        if let Err(message) = result {
            return LocalOutcome::Inspect(format!(
                "{message} Review the active branch before retrying."
            ));
        }
        let current = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string());
        match current.and_then(|current| {
            if current.head.as_ref() != Some(&review.head)
                || current.branch.as_ref() != Some(&review.branch)
                || !current.changes.is_empty()
            {
                return Err(
                    "The destination checkout changed. Inspect it before replaying.".into(),
                );
            }
            self.expect_local(worktree, &current, cancel)
        }) {
            Ok(()) => self.start_replay(worktree, review, cancel),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }

    fn switch_replay_branch(
        &self,
        worktree: &Worktree,
        branch: &str,
        start: Option<&ObjectId>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut args = vec![
            "switch",
            "--no-guess",
            "--no-recurse-submodules",
            "--no-overwrite-ignore",
        ];
        if let Some(start) = start {
            args.extend(["--no-track", "--create", branch, start.as_str()]);
        } else {
            args.extend(["--", branch]);
        }
        self.local_command(&worktree.root, &arguments(&args), None, None, cancel)
            .and_then(checked)
            .map(|_| ())
    }

    pub(super) fn return_from_replay(
        &self,
        worktree: &Worktree,
        original: &BranchPosition,
        tip: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<()> {
        let name = format!("refs/heads/{}", original.branch);
        let available = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?
            .into_iter()
            .any(|reference| {
                reference.name == name
                    && reference.object == original.head
                    && reference.worktree.is_none()
                    && reference.symbolic_target.is_none()
            });
        if !available {
            return Err("Cherry-pick finished on the destination. The original branch changed or is in use. Switch branches when ready.".into());
        }
        self.check_pull_paths(worktree, tip, &original.head, cancel)?;
        self.switch_replay_branch(worktree, &original.branch, None, cancel)?;
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if status.branch.as_ref() != Some(&original.branch)
            || status.head.as_ref() != Some(&original.head)
        {
            return Err(
                "The original branch changed during checkout. Inspect the repository.".into(),
            );
        }
        Ok(())
    }
}
