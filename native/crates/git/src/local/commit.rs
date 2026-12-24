use super::{RECOVERY_MARKER, Result, arguments, checked, object, read_limited, validate_identity};
use crate::{Git, review};
use desktop_core::{
    CancelToken, Change, ChangeKind, CommitAttribution, CommitBasis, CommitIdentity, CommitIntent,
    CommitReceipt, CommitSelection, DiffQuery, GitPath, IdentityPerson, LocalOutcome, ObjectId,
    StagedBasis, Status, WorkingIndex, Worktree,
};

mod assisted;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

impl Git {
    pub fn capture_index(
        &self,
        worktree: &Worktree,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<StagedBasis> {
        self.expect_local(worktree, expected, cancel)?;
        let basis = self.staged_basis(worktree, None, cancel)?;
        self.expect_local(worktree, expected, cancel)?;
        Ok(basis)
    }

    pub(crate) fn staged_basis(
        &self,
        worktree: &Worktree,
        index: Option<&Path>,
        cancel: &CancelToken,
    ) -> Result<StagedBasis> {
        let bytes = self.index_entries(worktree, index, cancel)?;
        Ok(StagedBasis(Sha256::digest(bytes).into()))
    }

    pub(super) fn index_entries(
        &self,
        worktree: &Worktree,
        index: Option<&Path>,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        let args = arguments(&["--no-optional-locks", "ls-files", "--stage", "-z"]);
        let mut spec = self.local_spec(&worktree.root, &args, index, None, &[]);
        spec.output_limit = 32 * 1024 * 1024;
        checked(
            self.process
                .run(&spec, cancel)
                .map_err(super::local_process_error)?,
        )
        .map(|output| output.stdout)
    }

    /// Whether the index marks paths `assume-unchanged` or `skip-worktree`. Status leaves
    /// changes to those files out.
    pub(super) fn has_hidden_entries(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<bool> {
        let entries = self
            .read(
                &worktree.root,
                "index flags",
                &["ls-files", "-v", "-z"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        Ok(entries.split(|byte| *byte == 0).any(|entry| {
            entry
                .first()
                .is_some_and(|tag| *tag == b'S' || tag.is_ascii_lowercase())
        }))
    }

    pub fn commit_attribution(
        &self,
        worktree: &Worktree,
        expected: &Status,
        amend: bool,
        identity: &CommitIdentity,
        cancel: &CancelToken,
    ) -> Result<CommitAttribution> {
        let environment = identity_environment(identity, amend)?;
        let configured = |variable| {
            let output = self.local_command_with_identity(
                &worktree.root, &arguments(&["var", variable]), None, None, &environment, cancel,
            ).and_then(checked)
                .map_err(|error| format!("Git could not resolve the commit identity. Check the repository's identity settings. {error}"))?;
            let text = std::str::from_utf8(&output.stdout)
                .map_err(|_| "Git returned an invalid commit identity.")?;
            let (name, tail) = text
                .rsplit_once(" <")
                .ok_or("Git returned an invalid commit identity.")?;
            let (email, _) = tail
                .split_once("> ")
                .ok_or("Git returned an invalid commit identity.")?;
            Ok::<_, String>(IdentityPerson {
                name: name.into(),
                email: email.into(),
            })
        };
        let author = if amend {
            let head = expected
                .head
                .as_ref()
                .ok_or("There is no commit to amend.")?;
            let bytes = self
                .read(
                    &worktree.root,
                    "original commit author",
                    &[
                        "show",
                        "--no-show-signature",
                        "-s",
                        "--format=%an%x00%ae",
                        head.as_str(),
                        "--",
                    ],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| "Git returned an invalid original author.")?;
            let (name, email) = text
                .trim_end_matches(['\n', '\r'])
                .split_once('\0')
                .ok_or("Git returned an invalid original author.")?;
            IdentityPerson {
                name: name.into(),
                email: email.into(),
            }
        } else {
            configured("GIT_AUTHOR_IDENT")?
        };
        let committer = configured("GIT_COMMITTER_IDENT")?;
        let setting = self
            .output(
                &worktree.root,
                "commit signing policy",
                &["config", "--type=bool", "--get", "commit.gpgsign"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let sign = match (setting.status.code(), setting.stdout.as_slice()) {
            (Some(0), b"true\n") => true,
            (Some(0), b"false\n") | (Some(1), b"") => false,
            _ => return Err("Git could not resolve commit.gpgsign. Check the repository's signing configuration.".into()),
        };
        Ok(CommitAttribution {
            identity: identity.clone(),
            author,
            committer,
            sign,
        })
    }

    pub fn capture_commit(
        &self,
        worktree: &Worktree,
        expected: &Status,
        paths: &[Change],
        cancel: &CancelToken,
    ) -> Result<CommitBasis> {
        self.expect_local(worktree, expected, cancel)?;
        let basis = self.whole_basis(worktree, expected, paths, cancel)?;
        self.expect_local(worktree, expected, cancel)?;
        Ok(basis)
    }

    pub(super) fn whole_basis(
        &self,
        worktree: &Worktree,
        expected: &Status,
        paths: &[Change],
        cancel: &CancelToken,
    ) -> Result<CommitBasis> {
        let current: HashSet<&Change> = expected.changes.iter().collect();
        let mut seen = HashSet::new();
        let mut files = Vec::with_capacity(paths.len());
        for change in paths {
            if !current.contains(change) || change.submodule.is_some() || !seen.insert(&change.path)
            {
                return Err("The selection contains an unsupported or stale path.".into());
            }
            if cancel.is_cancelled() {
                return Err("The commit preparation was cancelled.".into());
            }
            let relative = review::relative_path(&change.path)
                .map_err(|_| "A selected path is unsupported.")?;
            let path = review::worktree_path(&worktree.root, &relative)
                .map_err(|_| "A selected path moved outside the worktree.")?;
            let digest = match path.symlink_metadata() {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    let target = fs::read_link(path)
                        .map_err(|_| "Could not inspect a selected symbolic link.")?;
                    let mut digest = Sha256::new();
                    digest.update(b"symlink\0");
                    digest.update(target.as_os_str().as_encoded_bytes());
                    Some(digest.finalize().into())
                }
                Ok(metadata) if metadata.is_file() => Some(file_digest(&path, &metadata, cancel)?),
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound
                        && (change.worktree == b'D'
                            || change.index == b'D'
                            || change.kind == ChangeKind::Conflicted) =>
                {
                    None
                }
                _ => {
                    return Err(
                        "A selected file is unavailable, a directory or a nested repository."
                            .into(),
                    );
                }
            };
            files.push((change.path.clone(), digest));
        }
        Ok(CommitBasis(files))
    }

    pub(super) fn undo_commit(
        &self,
        worktree: &Worktree,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let head = expected
            .head
            .as_ref()
            .ok_or("There is no local commit to undo.")?;
        if expected.branch.is_none() {
            return Err("Switch to a branch before undoing a commit.".into());
        }
        if expected
            .changes
            .iter()
            .any(|change| change.kind != ChangeKind::Untracked && change.index != b'.')
        {
            return Err(
                "Undo preserves existing staged work. Resolve the staged changes in Git first."
                    .into(),
            );
        }
        // As in Desktop, a commit that is not on a remote can be undone on a branch with an
        // upstream too. Unlike Desktop, one that a tag, another branch or a publication
        // marker also holds is kept.
        if !self.local_only(worktree, expected, head, cancel)? {
            return Err(
                "Undo is available for commits that are not on a remote, a tag or another branch."
                    .into(),
            );
        }
        // A merge commit is undone to its first parent, as Desktop does after its warning: the
        // merged changes return to the working tree.
        let (_, parents) = self.commit_shape(worktree, head, cancel)?;
        let parent = parents.first();
        let root = &worktree.root;
        let message = self
            .read(
                root,
                "undo commit message",
                &[
                    "show",
                    "--no-show-signature",
                    "-s",
                    "--format=%B",
                    head.as_str(),
                    "--",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let message = std::str::from_utf8(&message)
            .map_err(|_| "The commit message cannot be restored as UTF-8.")?;
        let (summary, body) = message.split_once('\n').unwrap_or((message, ""));
        let summary = summary.to_owned();
        let mut body = body
            .strip_prefix('\n')
            .unwrap_or(body)
            .trim_end_matches('\n')
            .to_owned();
        let mut coauthors = Vec::new();
        let (paragraphs, trailers) = body.rsplit_once("\n\n").unwrap_or(("", &body));
        if !trailers.is_empty()
            && trailers.lines().all(|line| {
                line.split_once(": ").is_some_and(|(key, _)| {
                    !key.is_empty()
                        && key
                            .chars()
                            .all(|character| character.is_ascii_alphanumeric() || character == '-')
                })
            })
        {
            let remaining: Vec<_> = trailers
                .lines()
                .filter(|line| {
                    if let Some(author) = line.strip_prefix("Co-authored-by: ") {
                        coauthors.push(author.to_owned());
                        false
                    } else {
                        true
                    }
                })
                .collect();
            body = [paragraphs, &remaining.join("\n")]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        match self.rewind_worktree(worktree, expected, parent, "undo", cancel)? {
            LocalOutcome::Applied(message) => Ok(LocalOutcome::Undone {
                message,
                summary,
                body: body.trim_end_matches('\n').into(),
                coauthors,
            }),
            outcome => Ok(outcome),
        }
    }

    pub fn review_reset(
        &self,
        worktree: &Worktree,
        target: &ObjectId,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ResetReview> {
        self.expect_local(worktree, expected, cancel)?;
        let head = expected
            .head
            .as_ref()
            .ok_or("The current branch has no commit.")?;
        let branch = expected
            .branch
            .as_ref()
            .ok_or("Switch to a branch before resetting.")?;
        if expected.changes.iter().any(Change::is_staged) {
            return Err("The reset would replace the index. Keep your staged changes before reviewing a reset.".into());
        }
        if self.has_hidden_entries(worktree, cancel)? {
            return Err(
                "Reset here requires an index without sparse or assume-unchanged paths.".into(),
            );
        }
        let range = format!("{}..{}", target.as_str(), head.as_str());
        let records = self
            .read(
                &worktree.root,
                "review reset history",
                &[
                    "rev-list",
                    "--first-parent",
                    "--parents",
                    "--max-count=129",
                    &range,
                    "--",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let mut next = head.clone();
        let mut removed_commits = Vec::new();
        for row in records
            .split(|byte| *byte == b'\n')
            .filter(|row| !row.is_empty())
        {
            let mut fields = row.split(|byte| *byte == b' ');
            if fields.next() != Some(next.as_str().as_bytes()) {
                return Err(
                    "Git returned a different reset range than the selected branch.".into(),
                );
            }
            let parent = fields
                .next()
                .and_then(|id| ObjectId::parse(id, worktree.object_format))
                .filter(|_| fields.next().is_none())
                .ok_or("Reset here requires a linear range of ordinary commits.")?;
            if !self.unpublished(worktree, expected, &next, cancel)? {
                return Err(
                    "Reset here requires unpublished commits on an untracked branch.".into(),
                );
            }
            removed_commits.push(next);
            next = parent;
        }
        if &next != target || removed_commits.is_empty() || removed_commits.len() > 128 {
            return Err("Select a first-parent ancestor within 128 unpublished commits.".into());
        }
        let index = self.capture_index(worktree, expected, cancel)?;
        Ok(desktop_core::ResetReview {
            target: target.clone(),
            head: head.clone(),
            branch: branch.clone(),
            removed_commits,
            index,
        })
    }

    pub(super) fn run_reset(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &desktop_core::ResetReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_reset(worktree, &review.target, expected, cancel) {
            Ok(current) if &current == review => self
                .rewind_worktree(worktree, expected, Some(&review.target), "reset", cancel)
                .unwrap_or_else(LocalOutcome::Refused),
            Ok(_) => LocalOutcome::Refused("The reviewed reset range or index changed.".into()),
            Err(message) => LocalOutcome::Refused(message),
        }
    }

    fn rewind_worktree(
        &self,
        worktree: &Worktree,
        expected: &Status,
        parent: Option<&ObjectId>,
        action: &'static str,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let head = expected
            .head
            .as_ref()
            .ok_or("The current branch has no commit.")?;
        let branch = expected
            .branch
            .as_ref()
            .ok_or("Switch to a branch before rewriting its tip.")?;
        let branch = format!("refs/heads/{branch}");
        let root = &worktree.root;
        let index = worktree.git_dir.join("index");
        let original = read_index(&index)?;
        let temp = tempfile::tempdir_in(&worktree.git_dir)
            .map_err(|_| "Could not prepare the parent index.")?;
        let private = temp.path().join("index");
        // Merging into a copy of the index keeps the flags of the entries that stay, such as
        // `assume-unchanged` and `skip-worktree`.
        let args = match (parent, &original) {
            (Some(parent), Some(bytes)) => {
                fs::write(&private, bytes).map_err(|_| "Could not prepare the parent index.")?;
                arguments(&["read-tree", "-i", "-m", parent.as_str()])
            }
            (Some(parent), None) => arguments(&["read-tree", parent.as_str()]),
            (None, _) => arguments(&["read-tree", "--empty"]),
        };
        checked(self.local_command(root, &args, Some(&private), None, cancel)?)?;
        let recovery = format!("refs/desktop-native/{action}/{}", head.as_str());
        let transaction = format!(
            "start\nupdate {recovery} {}\n{}\nprepare\ncommit\n",
            head.as_str(),
            parent.map_or_else(
                || format!("delete {branch} {}", head.as_str()),
                |parent| format!("update {branch} {} {}", parent.as_str(), head.as_str())
            )
        );
        let lock = IndexLock::acquire(&index, &original)?;
        self.expect_local(worktree, expected, cancel)?;
        let marker = recovery_marker(
            worktree,
            action,
            &branch,
            Some(head),
            parent.map_or("unborn", ObjectId::as_str),
            &lock.token,
            None,
        )?;
        let result = self
            .local_command(
                root,
                &arguments(&[
                    "update-ref",
                    "-m",
                    &format!("Desktop Native: {action}"),
                    "--stdin",
                ]),
                None,
                Some(transaction.into_bytes()),
                cancel,
            )
            .and_then(checked);
        let status = self.status(worktree, &CancelToken::default());
        if result.is_ok()
            && status.as_ref().is_ok_and(|status| {
                status.head.as_ref() == parent && status.branch == expected.branch
            })
        {
            if lock.publish(&index, &original, &private).is_ok() && fs::remove_file(&marker).is_ok()
            {
                let message = if action == "undo" {
                    "Commit undone."
                } else {
                    "Branch reset."
                };
                Ok(LocalOutcome::Applied(format!(
                    "{message} Working files were preserved and the old tip is kept at {recovery}."
                )))
            } else {
                Ok(LocalOutcome::Inspect(format!(
                    "The operation moved the branch, but the index update failed. Inspect staged paths. The prior commit is kept at {recovery}."
                )))
            }
        } else {
            if result.is_err()
                && status.is_ok_and(|status| {
                    status.head.as_ref() == Some(head) && status.branch == expected.branch
                })
            {
                let _ = fs::remove_file(&marker);
            }
            Ok(LocalOutcome::Inspect(format!(
                "The branch change could not be verified. The index was preserved. Inspect the current branch and {recovery}. {}",
                result.err().unwrap_or_default()
            )))
        }
    }

    pub fn commit_with_receipt(
        &self,
        worktree: &Worktree,
        expected: &Status,
        intent: &CommitIntent,
        cancel: &CancelToken,
    ) -> (LocalOutcome, Option<CommitReceipt>) {
        if let Err(message) = self.expect_local(worktree, expected, cancel) {
            return (LocalOutcome::Refused(message), None);
        }
        let mut receipt = None;
        let outcome = self.commit_local(worktree, expected, intent, &mut receipt, cancel);
        (outcome, receipt)
    }

    pub(super) fn commit_local(
        &self,
        worktree: &Worktree,
        expected: &Status,
        intent: &CommitIntent,
        receipt: &mut Option<CommitReceipt>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let prepared = self.prepare_commit(worktree, expected, intent, &worktree.git_dir, cancel);
        let PreparedCommit {
            message,
            original,
            temp,
            tree,
            parents,
            preserved,
        } = match prepared {
            Ok(prepared) => prepared,
            Err(error) => return LocalOutcome::Refused(error),
        };
        let index = worktree.git_dir.join("index");
        // Git and its hooks receive the prepared alternate index. Reserve the real
        // index until the resulting tip is verified and the new index is published.
        let index_lock = match IndexLock::acquire(&index, &original) {
            Ok(lock) => lock,
            Err(error) => return LocalOutcome::Refused(error),
        };
        let private = temp.path().join("index");
        let mut args = arguments(&["commit", "--cleanup=verbatim", "--file=-"]);
        if intent.sign_off {
            args.push("--signoff".into());
        }
        if intent.amend {
            args.push("--amend".into());
        }
        if intent.allow_empty {
            args.push("--allow-empty".into());
        }
        if let Err(error) = self.expect_local(worktree, expected, cancel) {
            return LocalOutcome::Refused(error);
        }
        if let CommitSelection::Working {
            whole,
            basis,
            partial,
            ..
        } = &intent.selection
        {
            if self
                .whole_basis(worktree, expected, whole, cancel)
                .ok()
                .as_ref()
                != basis.as_ref()
            {
                return LocalOutcome::Refused(
                    "A selected file changed after confirmation. Review the working changes again."
                        .into(),
                );
            }
            if !partial.iter().all(|selection| {
                self.diff_review(worktree, &selection.query, cancel)
                    .is_ok_and(|review| {
                        review.selection_unavailable.is_none()
                            && review.document.raw() == selection.reviewed_patch
                    })
            }) {
                return LocalOutcome::Refused(
                    "The selected lines changed after confirmation. Review the diff again.".into(),
                );
            }
        }
        let Some(branch) = expected.branch.as_deref() else {
            return LocalOutcome::Refused("Switch to a branch before committing.".into());
        };
        let identity = intent
            .attribution
            .as_ref()
            .map_or(&CommitIdentity::Git, |review| &review.identity);
        let effective =
            match self.commit_attribution(worktree, expected, intent.amend, identity, cancel) {
                Ok(effective) => effective,
                Err(error) => return LocalOutcome::Refused(error),
            };
        if intent
            .attribution
            .as_ref()
            .is_some_and(|review| review != &effective)
        {
            return LocalOutcome::Refused(
                "The commit identity or signing policy changed after review. Review the commit again.".into(),
            );
        }
        args.push(
            if effective.sign {
                "--gpg-sign"
            } else {
                "--no-gpg-sign"
            }
            .into(),
        );
        let environment = match identity_environment(identity, intent.amend) {
            Ok(environment) => environment,
            Err(error) => return LocalOutcome::Refused(error),
        };
        let marker = match recovery_marker(
            worktree,
            "commit",
            branch,
            expected.head.as_ref(),
            tree.as_str(),
            &index_lock.token,
            preserved
                .as_ref()
                .map(|index| (&index.before, &index.after)),
        ) {
            Ok(marker) => marker,
            Err(error) => return LocalOutcome::Refused(error),
        };
        let result = self
            .local_command_with_identity(
                &worktree.root,
                &args,
                Some(&private),
                Some(message),
                &environment,
                cancel,
            )
            .and_then(checked)
            .map(|_| ());
        let reconcile = CancelToken::default();
        let current = self.status(worktree, &reconcile);
        match (current, result) {
            (Ok(status), Err(error)) if status.head == expected.head && status.branch == expected.branch => {
                if fs::remove_file(&marker).is_ok() {
                    LocalOutcome::Refused(format!("{error} The original index was preserved. Review working files for changes made by hooks."))
                } else {
                    LocalOutcome::Inspect(format!("{error} The index was preserved. The native recovery record could not be cleared."))
                }
            }
            (Ok(status), Ok(())) if status.branch == expected.branch => {
                let actual = status.head.as_ref().and_then(|id| {
                    let (actual_tree, actual_parents) = self.commit_shape(worktree, id, &reconcile).ok()?;
                    (actual_parents == parents).then_some((id, actual_tree))
                });
                // Hooks edit the private index, and Git commits what they leave there. A tip
                // with that very tree is this commit, as its hooks changed it.
                let hooked = actual.as_ref().is_some_and(|(_, actual_tree)| {
                    *actual_tree != tree
                        && self.index_tree(worktree, &private, &reconcile).as_ref() == Ok(actual_tree)
                });
                let verified = actual
                    .as_ref()
                    .filter(|(_, actual_tree)| hooked || *actual_tree == tree);
                if let Some((id, actual_tree)) = verified {
                    let id = *id;
                    // Without this list the commit still stands, but it is not pushed unseen.
                    let unselected = if hooked {
                        self.hook_additions(worktree, expected.head.as_ref(), &tree, actual_tree, &reconcile)
                    } else {
                        Ok(Vec::new())
                    };
                    let publish = if hooked && preserved.is_some() {
                        match self.project_hooked_commit(
                            worktree, expected.head.as_ref(), actual_tree, intent, &original, temp.path(), &reconcile,
                        ) {
                            Ok(path) => path,
                            Err(error) => {
                                return LocalOutcome::Inspect(format!(
                                    "Saved commit {} locally. A commit hook changed it, and your staged changes could not be carried over. {error} The staged changes were left as they were.",
                                    id.short()
                                ));
                            }
                        }
                    } else if let Some(preserved) = &preserved {
                        if self.staged_basis(worktree, Some(&private), &reconcile).as_ref() != Ok(&preserved.commit_index) {
                            let path = temp.keep();
                            return LocalOutcome::Inspect(format!(
                                "Saved commit {} locally. A hook changed the private index. The original index was preserved. Inspect the private indexes at {}.",
                                id.short(), path.display()
                            ));
                        }
                        temp.path().join("preserved-index")
                    } else {
                        private
                    };
                    if index_lock.publish(&index, &original, &publish).is_ok() && fs::remove_file(&marker).is_ok() {
                        if !intent.amend && unselected.as_ref().is_ok_and(Vec::is_empty) {
                            *receipt = Some(CommitReceipt { branch: branch.into(), tip: id.clone() });
                        }
                        let saved = format!("Saved commit {} locally.", id.short());
                        LocalOutcome::Applied(match unselected {
                            _ if !hooked => saved,
                            Ok(paths) if paths.is_empty() => {
                                format!("{saved} A commit hook changed the selected files first.")
                            }
                            Ok(paths) => format!(
                                "{saved} A commit hook also added changes you had not selected: {}. Review the commit before pushing it.",
                                listed(&paths)
                            ),
                            Err(_) => format!("{saved} A commit hook changed it. Review the commit before pushing it."),
                        })
                    } else {
                        LocalOutcome::Inspect(format!("Saved commit {} locally. Updating the working index failed. Inspect the staged paths before trying another action.", id.short()))
                    }
                } else {
                    LocalOutcome::Inspect("Git may have updated history or a hook may have changed the staged tree. Inspect the current commit and working changes before retrying.".into())
                }
            }
            (_, Err(error)) => LocalOutcome::Inspect(format!("{error} Commit outcome needs inspection. The index was preserved and no retry was attempted.")),
            _ => LocalOutcome::Inspect("Commit outcome needs inspection. The index was preserved and no retry was attempted.".into()),
        }
    }

    /// The tree Git would commit from this index.
    pub(super) fn index_tree(
        &self,
        worktree: &Worktree,
        index: &Path,
        cancel: &CancelToken,
    ) -> Result<ObjectId> {
        let output = checked(self.local_command(
            &worktree.root,
            &arguments(&["write-tree"]),
            Some(index),
            None,
            cancel,
        )?)?;
        object(&output.stdout, worktree)
    }

    /// The paths that differ between two trees; without a first one, all of the second.
    pub(super) fn tree_changes(
        &self,
        worktree: &Worktree,
        from: Option<&ObjectId>,
        to: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<Vec<GitPath>> {
        let mut args = match from {
            Some(from) => vec![
                "diff-tree",
                "--no-renames",
                "--name-only",
                "-z",
                "-r",
                from.as_str(),
            ],
            None => vec!["ls-tree", "--name-only", "-z", "-r"],
        };
        args.push(to.as_str());
        let bytes = self
            .read(&worktree.root, "changed tree paths", &args, cancel)
            .map_err(|error| error.to_string())?;
        Ok(bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| GitPath::new(path.to_vec()))
            .collect())
    }

    /// The paths a hook put into the commit that the prepared one did not touch.
    fn hook_additions(
        &self,
        worktree: &Worktree,
        head: Option<&ObjectId>,
        prepared: &ObjectId,
        actual: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<Vec<GitPath>> {
        let base = head
            .map(|head| self.commit_shape(worktree, head, cancel))
            .transpose()?
            .map(|(tree, _)| tree);
        let selected: HashSet<_> = self
            .tree_changes(worktree, base.as_ref(), prepared, cancel)?
            .into_iter()
            .collect();
        let mut added = self.tree_changes(worktree, Some(prepared), actual, cancel)?;
        added.retain(|path| !selected.contains(path));
        Ok(added)
    }

    /// Carries a commit changed by its hooks into a fresh copy of the staged index.
    #[allow(clippy::too_many_arguments)]
    fn project_hooked_commit(
        &self,
        worktree: &Worktree,
        head: Option<&ObjectId>,
        tree: &ObjectId,
        intent: &CommitIntent,
        original: &Option<Vec<u8>>,
        directory: &Path,
        cancel: &CancelToken,
    ) -> Result<PathBuf> {
        let CommitSelection::Working {
            index: WorkingIndex::Preserve(Some(basis)),
            ..
        } = &intent.selection
        else {
            return Err("The staged contents were not reviewed.".into());
        };
        let head = head.ok_or("The branch had no commit to compare with.")?;
        let (baseline, _) = self.commit_shape(worktree, head, cancel)?;
        let mut affected = Vec::new();
        for path in self.tree_changes(worktree, Some(&baseline), tree, cancel)? {
            affected.extend_from_slice(path.bytes());
            affected.push(0);
        }
        let projected = directory.join("hooked-index");
        fs::write(
            &projected,
            original.as_deref().ok_or("The staged index disappeared.")?,
        )
        .map_err(|_| "Could not copy the staged index.")?;
        self.project_working_commit(
            worktree,
            &directory.join("index"),
            &projected,
            basis,
            &baseline,
            tree,
            &affected,
            cancel,
        )?;
        Ok(projected)
    }

    fn prepare_commit(
        &self,
        worktree: &Worktree,
        expected: &Status,
        intent: &CommitIntent,
        private_directory: &Path,
        cancel: &CancelToken,
    ) -> Result<PreparedCommit> {
        let root = &worktree.root;
        if expected.branch.is_none() {
            return Err("Create and switch to a branch before committing.".into());
        }
        let has_staging = expected.changes.iter().any(Change::is_staged);
        if matches!(
            intent.selection,
            CommitSelection::Working {
                index: WorkingIndex::Clean,
                ..
            }
        ) && has_staging
        {
            return Err("Git's index contains staged changes. Review a staged commit or unstage those changes before committing a working selection.".into());
        }
        if matches!(intent.selection, CommitSelection::Staged { .. })
            && (!has_staging || intent.amend || intent.allow_empty)
        {
            return Err(
                "A staged commit requires existing staged changes and an ordinary new commit."
                    .into(),
            );
        }
        let index = worktree.git_dir.join("index");
        let original = read_index(&index)?;
        let (head_tree, parents) = match &expected.head {
            Some(id) => {
                let (tree, parents) = self.commit_shape(worktree, id, cancel)?;
                if intent.amend {
                    if parents.len() > 1 || !self.unpublished(worktree, expected, id, cancel)? {
                        return Err("Amend is available for unpublished ordinary local commits without an upstream.".into());
                    }
                    (Some(tree), parents)
                } else {
                    (Some(tree), vec![id.clone()])
                }
            }
            None if intent.amend => return Err("There is no commit to amend.".into()),
            None => (None, Vec::new()),
        };
        let message = commit_message(intent)?;
        let temp = tempfile::tempdir_in(private_directory)
            .map_err(|_| "Could not create a private Git index.")?;
        let private = temp.path().join("index");
        let private_command = |args: &[OsString], input| {
            self.local_command(root, args, Some(&private), input, cancel)
                .and_then(checked)
        };
        let preserve = match &intent.selection {
            CommitSelection::Working {
                index: WorkingIndex::Preserve(basis),
                ..
            } => {
                if !has_staging || intent.amend || intent.allow_empty {
                    return Err("Preserving staged changes requires an ordinary working-selection commit and existing staging.".into());
                }
                Some(
                    basis
                        .as_ref()
                        .ok_or("Review the index before committing a working selection.")?,
                )
            }
            _ => None,
        };
        if preserve.is_some() {
            private_command(
                &arguments(&[
                    "read-tree",
                    head_tree.as_ref().map_or("--empty", ObjectId::as_str),
                ]),
                None,
            )?;
        } else if let Some(bytes) = &original {
            fs::write(&private, bytes)
                .map_err(|_| "Could not copy the index into the private preparation area.")?;
        } else {
            private_command(&arguments(&["read-tree", "--empty"]), None)?;
        }
        if let CommitSelection::Staged { basis } = &intent.selection {
            if Some(&self.staged_basis(worktree, Some(&private), cancel)?) != basis.as_ref() {
                return Err(
                    "The staged contents changed after review. Review the staged commit again."
                        .into(),
                );
            }
            let tree = object(
                &private_command(&arguments(&["write-tree"]), None)?.stdout,
                worktree,
            )?;
            if head_tree.as_ref() == Some(&tree) {
                return Err("The reviewed index would produce an empty commit.".into());
            }
            self.expect_local(worktree, expected, cancel)?;
            return Ok(PreparedCommit {
                message,
                original,
                temp,
                tree,
                parents,
                preserved: None,
            });
        }
        let CommitSelection::Working {
            whole,
            basis,
            partial: selected_lines,
            ..
        } = &intent.selection
        else {
            unreachable!()
        };
        if self
            .whole_basis(worktree, expected, whole, cancel)
            .ok()
            .as_ref()
            != basis.as_ref()
            || basis.is_none()
        {
            return Err(
                "The selected files changed after review or their contents could not be captured."
                    .into(),
            );
        }
        if whole.iter().any(|change| change.original.is_some()) {
            return Err(
                "Review a staged commit to include a rename or copy already recorded by Git."
                    .into(),
            );
        }
        let baseline = object(
            &private_command(&arguments(&["write-tree"]), None)?.stdout,
            worktree,
        )?;
        if let Some(tree) = &head_tree {
            if &baseline != tree {
                return Err("The index contains changes outside the selected commit.".into());
            }
        } else {
            let paths = private_command(&arguments(&["ls-files", "-z"]), None)?;
            if !paths.stdout.is_empty() {
                return Err("The initial index already contains staged files.".into());
            }
        }
        let staged = expected.staged_paths();
        let mut selected = HashSet::new();
        let mut pathspec = Vec::new();
        for change in whole {
            if preserve.is_some() && staged.overlaps(&change.path) {
                return Err(
                    "A selected path overlaps staged changes. Exclude it and review again.".into(),
                );
            }
            selected.insert(change.path.clone());
            pathspec.extend_from_slice(change.path.bytes());
            pathspec.push(0);
        }
        if !pathspec.is_empty() {
            private_command(
                &arguments(&[
                    "--literal-pathspecs",
                    "add",
                    "--all",
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ]),
                Some(pathspec),
            )?;
        }
        for partial in selected_lines {
            let DiffQuery::Worktree { head, change, .. } = &partial.query else {
                return Err("Partial commits require a working diff.".into());
            };
            if head != &expected.head
                || !expected.changes.contains(change)
                || !selected.insert(change.path.clone())
            {
                return Err(format!(
                    "{} changed after you chose lines of it. Choose them again.",
                    change.path
                ));
            }
            if preserve.is_some() && staged.overlaps(&change.path) {
                return Err(
                    "A selected diff overlaps staged changes. Exclude it and review again.".into(),
                );
            }
            let review = self.diff_review(worktree, &partial.query, cancel).map_err(
                |_| "The selected lines could not be rechecked. Review the refreshed diff.",
            )?;
            if review.selection_unavailable.is_some()
                || review.document.raw() != partial.reviewed_patch
            {
                return Err(format!(
                    "{} changed after you chose lines of it. Choose them again.",
                    change.path
                ));
            }
            let patch = review
                .document
                .selected_patch(&partial.lines)
                .map_err(|_| "The selected lines cannot form a patch.")?
                .ok_or("Select at least one changed line.")?;
            private_command(
                &arguments(&["apply", "--cached", "--whitespace=nowarn", "-"]),
                Some(patch.forward),
            )?;
        }
        let tree = object(
            &private_command(&arguments(&["write-tree"]), None)?.stdout,
            worktree,
        )?;
        if tree == baseline && !intent.allow_empty && !intent.amend {
            return Err(
                "Include at least one changed file or line, or choose an empty commit explicitly."
                    .into(),
            );
        }
        let args = arguments(&[
            "diff-tree",
            "--no-renames",
            "--name-only",
            "-z",
            "-r",
            baseline.as_str(),
            tree.as_str(),
        ]);
        let affected = private_command(&args, None)?;
        if affected
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .any(|path| !selected.contains(&GitPath::new(path.to_vec())))
        {
            return Err("The prepared tree included paths outside the commit selection.".into());
        }
        let preserved = if let Some(basis) = preserve {
            let projected = temp.path().join("preserved-index");
            let bytes = original.as_deref().ok_or("The staged index disappeared.")?;
            fs::write(&projected, bytes)
                .map_err(|_| "Could not copy the staged index for commit preparation.")?;
            Some(self.project_working_commit(
                worktree,
                &private,
                &projected,
                basis,
                &baseline,
                &tree,
                &affected.stdout,
                cancel,
            )?)
        } else {
            None
        };
        if private_directory == worktree.git_dir {
            self.expect_local(worktree, expected, cancel)?;
        } else if cancel.is_cancelled()
            || super::external_operation(worktree).is_some()
            || self.status(worktree, cancel).as_ref().ok() != Some(expected)
        {
            return Err("Git state changed while preparing the assisted commit.".into());
        }
        Ok(PreparedCommit {
            message,
            original,
            temp,
            tree,
            parents,
            preserved,
        })
    }

    // Apply just the committed entries to a copy of the real index, preserving
    // its unrelated entries and flags. Verify the staged patch against both tips.
    #[allow(clippy::too_many_arguments)]
    fn project_working_commit(
        &self,
        worktree: &Worktree,
        commit_index: &Path,
        projected: &Path,
        basis: &StagedBasis,
        baseline: &ObjectId,
        tree: &ObjectId,
        affected: &[u8],
        cancel: &CancelToken,
    ) -> Result<PreservedIndex> {
        let before = self.staged_basis(worktree, Some(projected), cancel)?;
        if &before != basis {
            return Err(
                "The staged contents changed after review. Review the working commit again.".into(),
            );
        }
        let command = |index: &Path, args: &[OsString], input| {
            self.local_command(&worktree.root, args, Some(index), input, cancel)
                .and_then(checked)
        };
        let write_tree = arguments(&["write-tree"]);
        let staged_tree = object(&command(projected, &write_tree, None)?.stdout, worktree)?;
        let touched: HashSet<_> = affected
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .collect();
        let entries = self.index_entries(worktree, Some(commit_index), cancel)?;
        let mut update = Vec::new();
        let delete = format!("0 {}\t", "0".repeat(tree.as_str().len()));
        for path in &touched {
            update.extend_from_slice(delete.as_bytes());
            update.extend_from_slice(path);
            update.push(0);
        }
        for entry in entries
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let separator = entry
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or("Git returned an invalid index entry.")?;
            if touched.contains(&entry[separator + 1..]) {
                update.extend_from_slice(entry);
                update.push(0);
            }
        }
        command(
            projected,
            &arguments(&["update-index", "-z", "--index-info"]),
            Some(update),
        )?;
        let projected_tree = object(&command(projected, &write_tree, None)?.stdout, worktree)?;
        let raw_diff = |base: &ObjectId, tip: &ObjectId| {
            command(
                projected,
                &arguments(&[
                    "diff-tree",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "--no-commit-id",
                    "--ignore-submodules=none",
                    "-r",
                    "-z",
                    base.as_str(),
                    tip.as_str(),
                    "--",
                ]),
                None,
            )
            .map(|result| result.stdout)
        };
        if raw_diff(baseline, &staged_tree)? != raw_diff(tree, &projected_tree)? {
            return Err("The proposed commit would change the existing staged patch. Exclude overlapping paths and review again.".into());
        }
        Ok(PreservedIndex {
            before,
            after: self.staged_basis(worktree, Some(projected), cancel)?,
            commit_index: StagedBasis(Sha256::digest(entries).into()),
        })
    }

    pub(super) fn commit_shape(
        &self,
        worktree: &Worktree,
        id: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<(ObjectId, Vec<ObjectId>)> {
        let bytes = self
            .read(
                &worktree.root,
                "commit tree and parents",
                &[
                    "show",
                    "--no-show-signature",
                    "-s",
                    "--format=%T %P",
                    id.as_str(),
                    "--",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let mut fields = bytes
            .split(u8::is_ascii_whitespace)
            .filter(|part| !part.is_empty());
        let parse = |bytes| {
            ObjectId::parse(bytes, worktree.object_format)
                .ok_or_else(|| "Git returned an invalid commit identity.".to_owned())
        };
        let tree = parse(fields.next().ok_or("Git did not return a commit tree.")?)?;
        let parents = fields.map(parse).collect::<Result<Vec<_>>>()?;
        Ok((tree, parents))
    }

    pub(super) fn unpublished(
        &self,
        worktree: &Worktree,
        status: &Status,
        id: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<bool> {
        if status.upstream.is_some() {
            return Ok(false);
        }
        self.local_only(worktree, status, id, cancel)
    }

    pub(super) fn local_only(
        &self,
        worktree: &Worktree,
        status: &Status,
        id: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<bool> {
        if worktree.shallow {
            return Ok(false);
        }
        let references = self.publication_refs(worktree, id, cancel)?;
        let current = status
            .branch
            .as_ref()
            .map(|branch| format!("refs/heads/{branch}"));
        Ok(references
            .split(|byte| *byte == b'\n')
            .filter(|name| !name.is_empty())
            .all(|name| {
                current
                    .as_ref()
                    .is_some_and(|current| current.as_bytes() == name)
            }))
    }

    pub(super) fn publication_refs(
        &self,
        worktree: &Worktree,
        id: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        self.read(
            &worktree.root,
            "publication markers",
            &[
                "for-each-ref",
                "--format=%(refname)",
                "--contains",
                id.as_str(),
                "refs/heads",
                "refs/remotes",
                "refs/tags",
                "refs/desktop-native/published",
            ],
            cancel,
        )
        .map_err(|error| error.to_string())
    }
}

/// The first few paths, and how many more there are.
pub(super) fn listed(paths: &[GitPath]) -> String {
    const SHOWN: usize = 5;
    let mut text = paths
        .iter()
        .take(SHOWN)
        .map(GitPath::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if paths.len() > SHOWN {
        text.push_str(&format!(" and {} more", paths.len() - SHOWN));
    }
    text
}

struct PreparedCommit {
    message: Vec<u8>,
    original: Option<Vec<u8>>,
    temp: tempfile::TempDir,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    preserved: Option<PreservedIndex>,
}

struct PreservedIndex {
    before: StagedBasis,
    after: StagedBasis,
    commit_index: StagedBasis,
}

fn identity_environment(identity: &CommitIdentity, amend: bool) -> Result<Vec<(&str, &str)>> {
    let person = match identity {
        CommitIdentity::Git => return Ok(Vec::new()),
        CommitIdentity::Managed(Some(person)) | CommitIdentity::AssignedGitHub { person, .. }
            if person.is_valid() =>
        {
            person
        }
        CommitIdentity::Managed(_) | CommitIdentity::AssignedGitHub { .. } => return Err(
            "Assign a valid managed commit identity or choose Git configuration before committing."
                .into(),
        ),
    };
    let mut environment = vec![
        ("GIT_COMMITTER_NAME", person.name.as_str()),
        ("GIT_COMMITTER_EMAIL", person.email.as_str()),
    ];
    if !amend {
        environment.extend([
            ("GIT_AUTHOR_NAME", person.name.as_str()),
            ("GIT_AUTHOR_EMAIL", person.email.as_str()),
        ]);
    }
    Ok(environment)
}

fn file_digest(path: &Path, metadata: &fs::Metadata, cancel: &CancelToken) -> Result<[u8; 32]> {
    let mut file = File::open(path).map_err(|_| "A selected working file could not be read.")?;
    let mut digest = Sha256::new();
    digest.update(b"file\0");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        digest.update(metadata.permissions().mode().to_le_bytes());
    }
    digest.update(metadata.len().to_le_bytes());
    let mut bytes = [0; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Err("The commit preparation was cancelled.".into());
        }
        let count = file
            .read(&mut bytes)
            .map_err(|_| "A selected working file could not be read.")?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    Ok(digest.finalize().into())
}

pub(super) fn recovery_marker(
    worktree: &Worktree,
    operation: &str,
    branch: &str,
    old: Option<&ObjectId>,
    proposed: &str,
    token: &str,
    staged: Option<(&StagedBasis, &StagedBasis)>,
) -> Result<PathBuf> {
    let path = worktree.git_dir.join(RECOVERY_MARKER);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(|_| "An index recovery record already exists or cannot be created.")?;
    let version = if staged.is_some() { 3 } else { 2 };
    if writeln!(
        file,
        "version={version}\naction={operation}\nbranch={branch}\nold={}\nproposed={proposed}\nindex-lock={token}",
        old.map_or("unborn", ObjectId::as_str)
    )
    .and_then(|()| {
        if let Some((before, after)) = staged {
            for (label, basis) in [("index-before", before), ("index-after", after)] {
                write!(file, "{label}=")?;
                for byte in basis.0 {
                    write!(file, "{byte:02x}")?;
                }
                writeln!(file)?;
            }
        }
        Ok(())
    })
    .and_then(|()| file.sync_all())
    .is_err()
    {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(
            "The recovery record could not be saved. Git history was left in place.".into(),
        );
    }
    Ok(path)
}

fn commit_message(intent: &CommitIntent) -> Result<Vec<u8>> {
    let summary = intent.summary.trim();
    if summary.is_empty() || summary.chars().any(char::is_control) || intent.body.contains('\0') {
        return Err("Enter a single-line commit summary and a valid description.".into());
    }
    let mut message = summary.to_owned();
    if !intent.body.trim().is_empty() {
        message.push_str("\n\n");
        message.push_str(intent.body.replace("\r\n", "\n").trim_end_matches('\n'));
    }
    if !intent.coauthors.is_empty() {
        message.push('\n');
        for author in &intent.coauthors {
            validate_identity(&author.name, &author.email)?;
            message.push_str(&format!(
                "\nCo-authored-by: {} <{}>",
                author.name.trim(),
                author.email
            ));
        }
    }
    message.push('\n');
    Ok(message.into_bytes())
}

pub(super) fn read_index(path: &Path) -> Result<Option<Vec<u8>>> {
    read_limited(path, 64 * 1024 * 1024)
        .map_err(|_| "The Git index is unavailable, too large or has an unsupported type.".into())
}

pub(super) fn index_digest(bytes: Option<&[u8]>) -> StagedBasis {
    let mut hash = Sha256::new();
    hash.update([u8::from(bytes.is_some())]);
    if let Some(bytes) = bytes {
        hash.update(bytes);
    }
    StagedBasis(hash.finalize().into())
}

pub(super) struct IndexLock {
    path: PathBuf,
    file: Option<File>,
    pub(super) token: String,
}

impl IndexLock {
    pub(super) fn acquire(path: &Path, expected: &Option<Vec<u8>>) -> Result<Self> {
        Self::acquire_with_token(path, expected, Self::new_token(path)?)
    }

    fn new_token(path: &Path) -> Result<String> {
        let directory = path.parent().ok_or("The Git index path is invalid.")?;
        let reservation = tempfile::Builder::new()
            .prefix("desktop-native-index-")
            .rand_bytes(16)
            .tempdir_in(directory)
            .map_err(|_| "Could not generate a native index lock identifier.")?;
        reservation
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
            .ok_or_else(|| "The index lock identifier is invalid.".into())
    }

    pub(super) fn acquire_with_token(
        path: &Path,
        expected: &Option<Vec<u8>>,
        token: String,
    ) -> Result<Self> {
        let lock = path.with_extension("lock");
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&lock)
            .map_err(|_| "Git's index is locked. The existing lock was preserved.")?;
        if file
            .write_all(token.as_bytes())
            .and_then(|()| file.sync_all())
            .is_err()
            || file.try_lock().is_err()
        {
            drop(file);
            if read_limited(&lock, 256).ok().flatten().as_deref() == Some(token.as_bytes()) {
                let _ = fs::remove_file(&lock);
            }
            return Err("Could not reserve the native index lock. Inspect the repository's lock before retrying.".into());
        }
        let guard = Self {
            path: lock,
            file: Some(file),
            token,
        };
        if &read_index(path)? != expected {
            return Err(
                "Another Git process changed the index. Its staged changes were preserved.".into(),
            );
        }
        Ok(guard)
    }

    pub(super) fn publish(
        &self,
        path: &Path,
        expected: &Option<Vec<u8>>,
        private: &Path,
    ) -> Result<()> {
        let parent = path
            .parent()
            .ok_or("The Git index location is unavailable.")?;
        let bytes = read_index(private)?.ok_or("The private index is unavailable.")?;
        self.publish_contents(path, expected, &bytes, parent)
    }

    fn publish_contents(
        &self,
        path: &Path,
        expected: &Option<Vec<u8>>,
        bytes: &[u8],
        private_directory: &Path,
    ) -> Result<()> {
        if &read_index(path)? != expected {
            return Err(
                "Another process changed the index. Its staged changes were preserved.".into(),
            );
        }
        let mut prepared = tempfile::NamedTempFile::new_in(private_directory)
            .map_err(|_| "Could not prepare the index for publication.")?;
        // Replace on the same filesystem while index.lock still excludes Git writers.
        prepared
            .write_all(bytes)
            .and_then(|()| prepared.as_file().sync_all())
            .map_err(|_| "Could not write the prepared index.")?;
        prepared
            .persist(path)
            .map_err(|_| "Could not install the prepared index.")?;
        Ok(())
    }
}

impl Drop for IndexLock {
    fn drop(&mut self) {
        drop(self.file.take());
        if read_limited(&self.path, 256).ok().flatten().as_deref() == Some(self.token.as_bytes()) {
            let _ = fs::remove_file(&self.path);
        }
    }
}
