use super::{Git, Result, arguments, checked, inspect_operation, object, read_limited, review};
use desktop_core::{
    CancelToken, ChangeKind, CommitBasis, GitPath, LocalOutcome, MergeRelation, MergeReview,
    ObjectId, OperationDetails, OperationKind, OperationPhase, OperationStep, OperationStepReview,
    Reference, Status, Worktree,
};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, io::Write, path::PathBuf};

pub(super) const MERGE_OWNER: &str = "desktop-native-merge";
pub(super) const SQUASH_PROOF: &str = "desktop-native-squash-message";

pub(super) fn owns_merge(worktree: &Worktree, status: &Status, details: &OperationDetails) -> bool {
    Owner::read(worktree)
        .is_ok_and(|owner| owner.is_some_and(|owner| owner.matches(status, details)))
}

pub(super) fn owned_squash_source(
    worktree: &Worktree,
    status: &Status,
    details: &OperationDetails,
) -> Option<ObjectId> {
    let owner = Owner::read(worktree).ok()??;
    if !owner.squash || !owner.matches_head(status, details) {
        return None;
    }
    let message = squash_message(worktree).ok()?;
    let proof = read_limited(&worktree.git_dir.join(SQUASH_PROOF), 32).ok()??;
    (proof.as_slice() == &Sha256::digest(message)[..]).then_some(owner.source)
}

fn squash_message(worktree: &Worktree) -> Result<Vec<u8>> {
    read_limited(&worktree.git_dir.join("SQUASH_MSG"), 4 * 1024 * 1024)?
        .filter(|message| !message.is_empty())
        .ok_or_else(|| "Git did not leave a squash message for this operation.".into())
}

#[derive(Debug, PartialEq, Eq)]
struct Owner {
    branch: String,
    head: ObjectId,
    source: ObjectId,
    base: ObjectId,
    squash: bool,
}

impl Owner {
    fn path(worktree: &Worktree) -> PathBuf {
        worktree.git_dir.join(MERGE_OWNER)
    }

    fn read(worktree: &Worktree) -> Result<Option<Self>> {
        let Some(bytes) = read_limited(&Self::path(worktree), 4096)? else {
            return Ok(None);
        };
        let record =
            std::str::from_utf8(&bytes).map_err(|_| "The native merge record is unreadable.")?;
        let lines: Vec<_> = record.lines().collect();
        let [mode @ ("1" | "2"), branch, head, source, base] = lines.as_slice() else {
            return Err("The native merge record has an unsupported format.".into());
        };
        if branch.is_empty() || branch.chars().any(char::is_control) {
            return Err("The branch in the native merge record is invalid.".into());
        }
        let parse = |value: &str| {
            ObjectId::parse(value.as_bytes(), worktree.object_format)
                .ok_or("The native merge record contains an invalid object ID.")
        };
        Ok(Some(Self {
            branch: (*branch).to_owned(),
            head: parse(head)?,
            source: parse(source)?,
            base: parse(base)?,
            squash: *mode == "2",
        }))
    }

    fn begin(&self, worktree: &Worktree) -> Result<()> {
        if Self::read(worktree)?.is_some() {
            return Err("Review and clear the previous native merge record first.".into());
        }
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(Self::path(worktree))
            .map_err(|_| "Could not reserve the native merge record.")?;
        writeln!(
            file,
            "{}\n{}\n{}\n{}\n{}",
            if self.squash { 2 } else { 1 },
            self.branch,
            self.head.as_str(),
            self.source.as_str(),
            self.base.as_str(),
        )
        .and_then(|()| file.sync_all())
        .map_err(|_| {
            "Could not persist the native merge record. Inspect the repository before retrying."
                .into()
        })
    }

    fn finish(&self, worktree: &Worktree) -> Result<()> {
        if Self::read(worktree)?.as_ref() != Some(self) {
            return Err("The native merge record changed and was left in place.".into());
        }
        if self.squash && read_limited(&worktree.git_dir.join(SQUASH_PROOF), 32)?.is_some() {
            fs::remove_file(worktree.git_dir.join(SQUASH_PROOF)).map_err(
                |_| "Git finished, but the native squash message record could not be removed.",
            )?;
        }
        fs::remove_file(Self::path(worktree))
            .map_err(|_| "Git finished, but the native merge record could not be removed.".into())
    }

    fn matches_head(&self, status: &Status, operation: &OperationDetails) -> bool {
        status.branch.as_ref() == Some(&self.branch)
            && status.head.as_ref() == Some(&self.head)
            && operation.original_head.as_ref() == Some(&self.head)
    }

    fn matches(&self, status: &Status, operation: &OperationDetails) -> bool {
        self.matches_head(status, operation)
            && operation.commits.as_slice() == std::slice::from_ref(&self.source)
            && if self.squash {
                operation.kind == OperationKind::SquashMerge
            } else {
                operation.kind == OperationKind::Merge
            }
    }
}

impl Git {
    pub fn review_squash_merge(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<MergeReview> {
        let mut review = self.review_merge(worktree, source, expected, cancel)?;
        review.squash = true;
        Ok(review)
    }

    pub fn review_merge(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<MergeReview> {
        self.expect_local(worktree, expected, cancel)?;
        self.review_merge_graph(worktree, source, expected, cancel)
    }

    pub(super) fn review_merge_graph(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<MergeReview> {
        if !expected.changes.is_empty() || expected.branch.is_none() {
            return Err("Select a branch with a clean working tree before merging.".into());
        }
        if source.symbolic_target.is_some()
            || !(source.name.starts_with("refs/heads/") || source.name.starts_with("refs/remotes/"))
            || source.name.strip_prefix("refs/heads/") == expected.branch.as_deref()
            || !self
                .refs(worktree, cancel)
                .map_err(|error| error.to_string())?
                .contains(source)
        {
            return Err("Choose another branch whose reference has not changed.".into());
        }
        let head = expected
            .head
            .as_ref()
            .ok_or("Make an initial commit before merging.")?;
        let bases = self.read(
            &worktree.root, "merge base",
            &["merge-base", "--all", "--", head.as_str(), source.object.as_str()], cancel,
        ).map_err(|_| "The branches have no available common ancestor. Inspect their histories before merging.")?;
        let base = object(&bases, worktree)
            .map_err(|_| "The branches do not have exactly one available merge base.")?;
        let relation = if base == source.object {
            MergeRelation::UpToDate
        } else if &base == head {
            MergeRelation::FastForward
        } else {
            MergeRelation::Diverged
        };
        let range = format!("{}..{}", head.as_str(), source.object.as_str());
        let count = self
            .read(
                &worktree.root,
                "incoming commit count",
                &["rev-list", "--count", &range, "--"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let incoming_commits = std::str::from_utf8(&count)
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .ok_or("Git returned an invalid incoming commit count.")?;
        let overlapping_paths = if relation == MergeRelation::Diverged {
            let ours = self.merge_path_set(worktree, &base, head, cancel)?;
            let theirs = self.merge_path_set(worktree, &base, &source.object, cancel)?;
            ours.intersection(&theirs).count()
        } else {
            0
        };
        self.expect_git_state(worktree, expected, cancel)?;
        Ok(MergeReview {
            source: source.clone(),
            head: head.clone(),
            base,
            relation,
            incoming_commits,
            overlapping_paths,
            squash: false,
        })
    }

    pub(super) fn run_merge(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &MergeReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        self.run_merge_with_policy(worktree, expected, review, false, cancel)
    }

    pub(super) fn run_merge_with_policy(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &MergeReview,
        no_fast_forward: bool,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let current = if review.squash {
            self.review_squash_merge(worktree, &review.source, expected, cancel)
        } else {
            self.review_merge(worktree, &review.source, expected, cancel)
        };
        let branch = match current {
            Ok(current) if &current == review => {
                expected.branch.as_deref().expect("review verified branch")
            }
            Ok(_) => {
                return LocalOutcome::Refused(
                    "The merge plan changed. Review the branches again.".into(),
                );
            }
            Err(message) => return LocalOutcome::Refused(message),
        };
        if review.relation == MergeRelation::UpToDate {
            return LocalOutcome::Applied(
                "The current branch already contains the selected branch.".into(),
            );
        }
        self.start_reviewed_merge(worktree, expected, review, branch, no_fast_forward, cancel)
    }

    pub(super) fn start_reviewed_merge(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &MergeReview,
        branch: &str,
        no_fast_forward: bool,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let owner = Owner {
            branch: branch.to_owned(),
            head: review.head.clone(),
            source: review.source.object.clone(),
            base: review.base.clone(),
            squash: review.squash,
        };
        if let Err(message) = owner.begin(worktree) {
            return LocalOutcome::Refused(message);
        }
        if let Err(message) = self.expect_git_state(worktree, expected, cancel) {
            return LocalOutcome::Refused(message);
        }
        if review.squash {
            return self.start_squash_merge(worktree, &owner, cancel);
        }
        let fast_forward = review.relation == MergeRelation::FastForward && !no_fast_forward;
        let mode = if fast_forward { "--ff-only" } else { "--no-ff" };
        let source = review
            .source
            .name
            .strip_prefix("refs/heads/")
            .or_else(|| review.source.name.strip_prefix("refs/remotes/"))
            .unwrap_or(&review.source.name);
        let message = format!("Merge branch '{source}' into {branch}");
        let result = self.merge_command(
            worktree,
            &[
                "merge",
                mode,
                "--no-edit",
                "--no-autostash",
                "--no-overwrite-ignore",
                "-m",
                &message,
                "--",
                owner.source.as_str(),
            ],
            cancel,
        );
        self.finish_merge(worktree, &owner, fast_forward, result)
    }

    pub fn review_operation_step(
        &self,
        worktree: &Worktree,
        step: &OperationStep,
        operation: &OperationDetails,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<OperationStepReview> {
        if matches!(
            operation.kind,
            OperationKind::CherryPick | OperationKind::Revert | OperationKind::Rebase
        ) {
            return self.review_replay_step(worktree, step, operation, expected, cancel);
        }
        let validate = || -> Result<()> {
            let status = self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?;
            if &status != expected
                || inspect_operation(worktree, &status).as_ref() != Some(operation)
            {
                return Err(
                    "The merge state changed. Refresh and review the operation again.".into(),
                );
            }
            if !matches!(
                operation.kind,
                OperationKind::Merge | OperationKind::SquashMerge
            ) || operation.commits.len() != 1
                || expected.head.is_none()
                || operation.original_head != expected.head
                || expected.branch.is_none()
                || !matches!(
                    operation.phase,
                    OperationPhase::Conflicts | OperationPhase::AwaitingContinuation
                )
            {
                return Err(
                    "This merge state requires inspection in Git before it can be continued here."
                        .into(),
                );
            }
            Ok(())
        };
        validate()?;
        let files = match step {
            OperationStep::Skip => return Err("An ordinary merge has no commit to skip.".into()),
            OperationStep::Stage(path) => {
                let change = expected
                    .changes
                    .iter()
                    .find(|change| {
                        &change.path == path
                            && change.kind == ChangeKind::Conflicted
                            && change.submodule.is_none()
                    })
                    .ok_or("This file no longer has a supported unresolved merge conflict.")?;
                self.whole_basis(worktree, expected, std::slice::from_ref(change), cancel)?
            }
            OperationStep::Continue => {
                let nested =
                    self.recursive_operation_paths(worktree, expected, operation, cancel)?;
                if operation.conflicts != 0
                    || expected.changes.iter().any(|change| {
                        change.kind != ChangeKind::Untracked
                            && change.worktree != b'.'
                            && !nested.contains(&change.path)
                    })
                {
                    return Err("Resolve and stage the conflict files and review any remaining unstaged changes first.".into());
                }
                let owner =
                    Owner::read(worktree)?.filter(|owner| owner.matches(expected, operation));
                if let Some(owner) = owner {
                    let paths = self.merge_paths(worktree, &owner, cancel)?;
                    if expected.changes.iter().any(|change| {
                        change.kind != ChangeKind::Untracked
                            && (!paths.contains(&change.path)
                                || change
                                    .original
                                    .as_ref()
                                    .is_some_and(|path| !paths.contains(path)))
                    }) {
                        return Err(
                            "The index contains staged paths outside the reviewed merge.".into(),
                        );
                    }
                } else if operation.kind == OperationKind::SquashMerge {
                    return Err("The reviewed squash merge record is unavailable.".into());
                }
                CommitBasis(Vec::new())
            }
            OperationStep::Abort => {
                let owner = Owner::read(worktree)?.filter(|owner| owner.matches(expected, operation))
                    .ok_or("Abort is available for a merge this app started from a verified clean worktree.")?;
                let affected = self.merge_paths(worktree, &owner, cancel)?;
                self.reject_ignored_overlap(worktree, &affected, cancel)?;
                if expected.changes.iter().any(|change| {
                    change.kind == ChangeKind::Untracked && affected.contains(&change.path)
                }) {
                    return Err(
                        "An untracked file overlaps the merge paths. Preserve it before aborting."
                            .into(),
                    );
                }
                let nested =
                    self.recursive_operation_paths(worktree, expected, operation, cancel)?;
                let changed: Vec<_> = expected
                    .changes
                    .iter()
                    .filter(|change| change.kind != ChangeKind::Untracked)
                    .cloned()
                    .collect();
                if changed.iter().any(|change| {
                    !affected.contains(&change.path)
                        || change
                            .original
                            .as_ref()
                            .is_some_and(|path| !affected.contains(path))
                }) {
                    return Err("There are changes outside the merge paths. Preserve them in Git before aborting.".into());
                }
                let ordinary: Vec<_> = changed
                    .into_iter()
                    .filter(|change| !nested.contains(&change.path))
                    .collect();
                self.whole_basis(worktree, expected, &ordinary, cancel)?
            }
        };
        let index = self.staged_basis(worktree, None, cancel)?;
        validate()?;
        Ok(OperationStepReview {
            step: step.clone(),
            operation: operation.clone(),
            index,
            files,
        })
    }

    pub(super) fn run_operation_step(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &OperationStepReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        if matches!(
            review.operation.kind,
            OperationKind::CherryPick | OperationKind::Revert | OperationKind::Rebase
        ) {
            return self.run_replay_step(worktree, expected, review, cancel);
        }
        match self.review_operation_step(
            worktree,
            &review.step,
            &review.operation,
            expected,
            cancel,
        ) {
            Ok(current) if &current == review => {}
            Ok(_) => {
                return LocalOutcome::Refused(
                    "The index or reviewed file changed. Review the merge again.".into(),
                );
            }
            Err(message) => return LocalOutcome::Refused(message),
        }
        match &review.step {
            OperationStep::Stage(path) => self.stage_operation_resolution(worktree, path, cancel),
            OperationStep::Skip => {
                LocalOutcome::Refused("An ordinary merge has no commit to skip.".into())
            }
            OperationStep::Continue => {
                let head = expected.head.as_ref().expect("review verified head");
                let source = &review.operation.commits[0];
                let record = Owner::read(worktree)
                    .ok()
                    .flatten()
                    .filter(|owner| owner.matches(expected, &review.operation));
                if review.operation.kind == OperationKind::SquashMerge {
                    let Some(record) = record else {
                        return LocalOutcome::Refused("The native squash record changed.".into());
                    };
                    return self.complete_squash_merge(worktree, &record, expected, cancel);
                }
                let result = self.merge_command(worktree, &["merge", "--continue"], cancel);
                self.verify_merge_result(worktree, head, source, false, record.as_ref(), result)
            }
            OperationStep::Abort => {
                let record = match Owner::read(worktree) {
                    Ok(Some(owner)) if owner.matches(expected, &review.operation) => owner,
                    _ => return LocalOutcome::Refused("The native merge record changed.".into()),
                };
                let result = if record.squash {
                    self.merge_command(
                        worktree,
                        &["reset", "--merge", record.head.as_str()],
                        cancel,
                    )
                } else {
                    self.merge_command(worktree, &["merge", "--abort"], cancel)
                };
                let check = CancelToken::default();
                let restored = self.status(worktree, &check).is_ok_and(|after| {
                    after.head.as_ref() == Some(&record.head)
                        && after.branch.as_ref() == Some(&record.branch)
                        && after
                            .changes
                            .iter()
                            .all(|change| change.kind == ChangeKind::Untracked)
                        && inspect_operation(worktree, &after).is_none()
                });
                if result.is_ok() && restored {
                    match record.finish(worktree) {
                        Ok(()) => LocalOutcome::Applied(
                            "Merge aborted. The original branch tip was restored.".into(),
                        ),
                        Err(message) => LocalOutcome::Inspect(message),
                    }
                } else {
                    LocalOutcome::Inspect(result.err().unwrap_or_else(|| {
                        "Git could not verify the original merge state. Inspect the worktree."
                            .into()
                    }))
                }
            }
        }
    }

    pub(super) fn stage_operation_resolution(
        &self,
        worktree: &Worktree,
        path: &GitPath,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let Ok(path_arg) = review::relative_path(path) else {
            return LocalOutcome::Refused("The conflict path is unsupported.".into());
        };
        let mut command = arguments(&["--literal-pathspecs", "add", "-A", "--"]);
        command.push(path_arg.into_os_string());
        let result = self
            .local_command(&worktree.root, &command, None, None, cancel)
            .and_then(checked);
        let after = self.status(worktree, &CancelToken::default());
        if result.is_ok()
            && after.is_ok_and(|after| {
                !after
                    .changes
                    .iter()
                    .any(|change| &change.path == path && change.kind == ChangeKind::Conflicted)
            })
        {
            LocalOutcome::Applied(format!("Staged resolution for {path}."))
        } else {
            LocalOutcome::Inspect(
                result
                    .err()
                    .unwrap_or_else(|| "Git did not verify the staged resolution.".into()),
            )
        }
    }

    fn start_squash_merge(
        &self,
        worktree: &Worktree,
        owner: &Owner,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let result = self.merge_command(
            worktree,
            &[
                "merge",
                "--squash",
                "--ff",
                "--no-autostash",
                "--no-overwrite-ignore",
                "--",
                owner.source.as_str(),
            ],
            cancel,
        );
        let state = match self.status(worktree, &CancelToken::default()) {
            Ok(status)
                if status.branch.as_ref() == Some(&owner.branch)
                    && status.head.as_ref() == Some(&owner.head) =>
            {
                status
            }
            _ => {
                return LocalOutcome::Inspect(
                    "Git did not retain the reviewed branch tip during squash preparation.".into(),
                );
            }
        };
        let message = match squash_message(worktree) {
            Ok(message) => message,
            Err(message) => return LocalOutcome::Inspect(result.err().unwrap_or(message)),
        };
        let proof = Sha256::digest(message);
        if fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(worktree.git_dir.join(SQUASH_PROOF))
            .and_then(|mut file| file.write_all(&proof).and_then(|()| file.sync_all()))
            .is_err()
        {
            return LocalOutcome::Inspect("Git prepared a squash merge, but the native message record could not be saved. Inspect it in Git.".into());
        }
        if let Err(message) = result {
            return LocalOutcome::Inspect(message);
        }
        self.complete_squash_merge(worktree, owner, &state, cancel)
    }

    fn complete_squash_merge(
        &self,
        worktree: &Worktree,
        owner: &Owner,
        status: &Status,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let Some(operation) = inspect_operation(worktree, status)
            .filter(|operation| owner.matches(status, operation))
        else {
            return LocalOutcome::Inspect("Git did not report the reviewed squash merge. Inspect the index before committing.".into());
        };
        if let Err(message) = self.review_operation_step(
            worktree,
            &OperationStep::Continue,
            &operation,
            status,
            cancel,
        ) {
            return LocalOutcome::Inspect(message);
        }
        let message = match squash_message(worktree) {
            Ok(message) => message,
            Err(message) => return LocalOutcome::Inspect(message),
        };
        let result = self
            .local_command(
                &worktree.root,
                &arguments(&["commit", "--file=-"]),
                None,
                Some(message),
                cancel,
            )
            .and_then(checked);
        if let Err(message) = result {
            return LocalOutcome::Inspect(message);
        }
        let check = CancelToken::default();
        let verified = self.status(worktree, &check).is_ok_and(|status| {
            status.branch.as_ref() == Some(&owner.branch)
                && inspect_operation(worktree, &status).is_none()
                && status.head.as_ref().is_some_and(|tip| {
                    self.commit_shape(worktree, tip, &check)
                        .is_ok_and(|(_, parents)| {
                            parents.as_slice() == std::slice::from_ref(&owner.head)
                        })
                })
        });
        if !verified {
            return LocalOutcome::Inspect("Git did not report the reviewed single-parent squash commit. Inspect the branch before retrying.".into());
        }
        match owner.finish(worktree) {
            Ok(()) => LocalOutcome::Applied("Squash merge completed.".into()),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }

    fn merge_paths(
        &self,
        worktree: &Worktree,
        owner: &Owner,
        cancel: &CancelToken,
    ) -> Result<HashSet<GitPath>> {
        let mut paths = self.merge_path_set(worktree, &owner.base, &owner.head, cancel)?;
        paths.extend(self.merge_path_set(worktree, &owner.base, &owner.source, cancel)?);
        Ok(paths)
    }

    fn merge_path_set(
        &self,
        worktree: &Worktree,
        base: &ObjectId,
        tip: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<HashSet<GitPath>> {
        let bytes = self
            .read(
                &worktree.root,
                "merge paths",
                &[
                    "diff",
                    "--name-only",
                    "--no-ext-diff",
                    "--no-renames",
                    "-z",
                    base.as_str(),
                    tip.as_str(),
                    "--",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !bytes.is_empty() && !bytes.ends_with(b"\0") {
            return Err("The merge path list is incomplete.".into());
        }
        Ok(bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| GitPath::new(path.to_owned()))
            .collect())
    }

    pub(super) fn merge_command(
        &self,
        worktree: &Worktree,
        command: &[&str],
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut args = arguments(&[
            "-c",
            "merge.autoStash=false",
            "-c",
            "rerere.enabled=false",
            "-c",
            "submodule.recurse=false",
        ]);
        args.extend(arguments(command));
        self.local_command_with_identity(
            &worktree.root,
            &args,
            None,
            None,
            &[("GIT_EDITOR", ":")],
            cancel,
        )
        .and_then(checked)
        .map(|_| ())
    }

    fn finish_merge(
        &self,
        worktree: &Worktree,
        owner: &Owner,
        fast_forward: bool,
        result: Result<()>,
    ) -> LocalOutcome {
        self.verify_merge_result(
            worktree,
            &owner.head,
            &owner.source,
            fast_forward,
            Some(owner),
            result,
        )
    }

    fn verify_merge_result(
        &self,
        worktree: &Worktree,
        old: &ObjectId,
        source: &ObjectId,
        fast_forward: bool,
        owner: Option<&Owner>,
        result: Result<()>,
    ) -> LocalOutcome {
        let cancel = CancelToken::default();
        let Ok(status) = self.status(worktree, &cancel) else {
            return LocalOutcome::Inspect(
                "Git finished running. Refresh to inspect the merge result.".into(),
            );
        };
        if inspect_operation(worktree, &status)
            .is_some_and(|operation| operation.kind == OperationKind::Merge)
        {
            return LocalOutcome::Inspect(
                if result.is_err()
                    && status
                        .changes
                        .iter()
                        .any(|change| change.kind == ChangeKind::Conflicted)
                {
                    "The branches have conflicts. Review the files and stage their resolutions."
                        .into()
                } else {
                    result
                        .err()
                        .unwrap_or_else(|| "The merge needs completion in Changes.".into())
                },
            );
        }
        let verified = result.is_ok()
            && status.head.as_ref().is_some_and(|head| {
                if fast_forward {
                    head == source
                } else {
                    self.commit_shape(worktree, head, &cancel)
                        .is_ok_and(|(_, parents)| parents == [old.clone(), source.clone()])
                }
            });
        if !verified || inspect_operation(worktree, &status).is_some() {
            return LocalOutcome::Inspect(result.err().unwrap_or_else(|| "Git did not report the reviewed merge result. Inspect the branch before retrying.".into()));
        }
        if let Some(owner) = owner {
            if status.branch.as_ref() != Some(&owner.branch) {
                return LocalOutcome::Inspect(
                    "The current branch changed. Inspect the result and the native merge record."
                        .into(),
                );
            }
            if let Err(message) = owner.finish(worktree) {
                return LocalOutcome::Inspect(message);
            }
        }
        LocalOutcome::Applied(if fast_forward {
            "Branch fast-forwarded.".into()
        } else {
            "Merge completed.".into()
        })
    }
}
