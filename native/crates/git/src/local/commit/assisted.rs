use super::super::recovery::AssistedJournal;
use super::*;
use desktop_core::{
    AssistedCapture, AssistedCommitBatch, AssistedProposalUnit, AssistedSelectedPath, ConflictSide,
    DiffError, MAX_ASSISTED_CONTENT_BYTES, MAX_ASSISTED_PATHS, assisted_unit_id,
    diff::{Document, Kind},
};
use std::collections::BTreeMap;

const MAX_PREPARED_INDEX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SPLIT_PATCH_BYTES: usize = 8 * 1024 * 1024;

impl Git {
    pub fn capture_assisted_content(
        &self,
        worktree: &Worktree,
        expected: &Status,
        selection: &[AssistedSelectedPath],
        cancel: &CancelToken,
    ) -> Result<AssistedCapture> {
        if expected.branch.is_none() || expected.head.is_none() {
            return Err(
                "Assisted proposals require a checked-out branch with an existing commit.".into(),
            );
        }
        if selection.is_empty() || selection.len() > MAX_ASSISTED_PATHS {
            return Err("Select a supported set of changes before requesting a proposal.".into());
        }
        let paths = selection
            .iter()
            .map(|path| path.change.clone())
            .collect::<Vec<_>>();
        let index = self.capture_assisted_index(worktree, expected, cancel)?;
        let context = self.assisted_context(worktree, &paths, cancel)?;
        let basis = self.capture_commit(worktree, expected, &paths, cancel)?;
        let mut remaining = MAX_ASSISTED_CONTENT_BYTES;
        let mut units = Vec::with_capacity(selection.len());
        let mut split_candidates = Vec::with_capacity(selection.len());
        let mut split_budget = MAX_SPLIT_PATCH_BYTES;
        for (position, selected) in selection.iter().enumerate() {
            if selected.change.original.is_some() || selected.change.submodule.is_some() {
                return Err("This proposal cannot include a rename, copy or submodule.".into());
            }
            let query = DiffQuery::Worktree {
                head: expected.head.clone(),
                change: selected.change.clone(),
                conflict: ConflictSide::Ours,
            };
            let review = match self.diff_review(worktree, &query, cancel) {
                Ok(review) => {
                    if let Some(partial) = &selected.partial
                        && (partial.query != query
                            || review.selection_unavailable.is_some()
                            || review.document.raw() != partial.reviewed_patch
                            || review
                                .document
                                .selected_patch(&partial.lines)
                                .ok()
                                .flatten()
                                .is_none())
                    {
                        return Err("The selected lines changed. Review the refreshed diff.".into());
                    }
                    Some(review)
                }
                Err(DiffError::Large) if selected.partial.is_none() => None,
                Err(_) => {
                    return Err("Could not verify the selected changes for this proposal.".into());
                }
            };
            let selected_diff = review
                .as_ref()
                .and_then(|review| selected_text(&review.document, selected, remaining));
            remaining -= selected_diff.as_ref().map_or(0, String::len);
            let split = review
                .filter(|review| {
                    selected_diff.is_some()
                        && review.selection_unavailable.is_none()
                        && review.document.raw().len() <= split_budget
                })
                .and_then(|review| {
                    let lines = selected.partial.as_ref().map_or_else(
                        || review.document.changed_lines().collect(),
                        |partial| partial.lines.clone(),
                    );
                    let count = std::num::NonZeroU32::new(u32::try_from(lines.len()).ok()?)?;
                    if count.get() < 2 || review.document.selected_patch(&lines).ok()?.is_none() {
                        return None;
                    }
                    split_budget -= review.document.raw().len();
                    Some((
                        count,
                        desktop_core::PartialSelection {
                            query,
                            reviewed_patch: review.document.raw().to_vec(),
                            lines,
                        },
                    ))
                });
            units.push(AssistedProposalUnit {
                id: assisted_unit_id(position),
                change: selected.change.description(),
                selected_diff,
                changed_lines: split.as_ref().map(|(count, _)| *count),
            });
            split_candidates.push(split.map(|(_, partial)| partial));
        }
        if self.capture_assisted_index(worktree, expected, cancel)? != index
            || self.capture_commit(worktree, expected, &paths, cancel)? != basis
            || self.assisted_context(worktree, &paths, cancel)? != context
        {
            return Err(
                "The selected changes or index moved during capture. Review them again.".into(),
            );
        }
        Ok(AssistedCapture {
            units,
            basis,
            index,
            split_candidates,
            context: Some(context),
        })
    }

    fn assisted_context(
        &self,
        worktree: &Worktree,
        paths: &[Change],
        cancel: &CancelToken,
    ) -> Result<StagedBasis> {
        let head = self
            .local_command(
                &worktree.root,
                &arguments(&["symbolic-ref", "-q", "HEAD"]),
                None,
                None,
                cancel,
            )
            .and_then(checked)?;
        let config = self.local_command(
            &worktree.root,
            &arguments(&[
                "config",
                "--null",
                "--get-regexp",
                "^core[.](autocrlf|eol|filemode|safecrlf)$",
            ]),
            None,
            None,
            cancel,
        )?;
        if !config.status.success() && config.status.code() != Some(1) {
            return Err("Could not capture Git conversion settings.".into());
        }
        let mut digest = Sha256::new();
        for value in [&head.stdout, &config.stdout] {
            digest.update((value.len() as u64).to_le_bytes());
            digest.update(value);
        }
        for change in paths {
            let relative = review::relative_path(&change.path)
                .map_err(|_| "A selected path is unsupported.")?;
            let attributes = self
                .attributes(worktree, &relative, cancel)
                .map_err(|_| "Could not verify the selected path's Git attributes.")?;
            for triplet in attributes
                .split(|byte| *byte == 0)
                .collect::<Vec<_>>()
                .as_chunks::<3>()
                .0
            {
                if matches!(triplet[1], b"filter" | b"working-tree-encoding")
                    && !matches!(triplet[2], b"unspecified" | b"unset")
                {
                    return Err("A selected path uses a Git filter or working-tree encoding. Commit it manually.".into());
                }
            }
            digest.update((attributes.len() as u64).to_le_bytes());
            digest.update(attributes);
            let target = review::worktree_path(&worktree.root, &relative)
                .map_err(|_| "A selected path moved outside the worktree.")?;
            match target.symlink_metadata() {
                Ok(metadata) => {
                    digest.update([
                        u8::from(metadata.is_file()),
                        u8::from(metadata.is_symlink()),
                    ]);
                    digest.update(metadata.len().to_le_bytes());
                    let time = metadata
                        .modified()
                        .map_err(|_| "Could not read a selected file timestamp.")?;
                    let duration = time.duration_since(std::time::UNIX_EPOCH);
                    digest.update([u8::from(duration.is_ok())]);
                    digest.update(
                        duration
                            .unwrap_or_else(|error| error.duration())
                            .as_nanos()
                            .to_le_bytes(),
                    );
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => digest.update([2]),
                Err(_) => return Err("Could not inspect metadata for a selected path.".into()),
            }
        }
        Ok(StagedBasis(digest.finalize().into()))
    }

    pub fn capture_assisted_index(
        &self,
        worktree: &Worktree,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<StagedBasis> {
        self.expect_local(worktree, expected, cancel)?;
        let index = read_index(&worktree.git_dir.join("index"))?;
        self.expect_local(worktree, expected, cancel)?;
        Ok(index_digest(index.as_deref()))
    }

    pub(crate) fn apply_assisted(
        &self,
        worktree: &Worktree,
        expected: &Status,
        batch: &AssistedCommitBatch,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        self.apply_assisted_with_receipt(worktree, expected, batch, cancel)
            .0
    }

    pub fn apply_assisted_with_receipt(
        &self,
        worktree: &Worktree,
        expected: &Status,
        batch: &AssistedCommitBatch,
        cancel: &CancelToken,
    ) -> (LocalOutcome, Option<CommitReceipt>) {
        let mut receipt = None;
        let outcome = self
            .apply_assisted_checked(worktree, expected, batch, &mut receipt, cancel)
            .unwrap_or_else(LocalOutcome::Refused);
        (outcome, receipt)
    }

    fn apply_assisted_checked(
        &self,
        worktree: &Worktree,
        expected: &Status,
        batch: &AssistedCommitBatch,
        receipt: &mut Option<CommitReceipt>,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        self.expect_local(worktree, expected, cancel)?;
        let branch = expected
            .branch
            .as_deref()
            .ok_or("Switch to a branch first.")?;
        let base = expected
            .head
            .as_ref()
            .ok_or("Create an initial commit first.")?;
        let index = worktree.git_dir.join("index");
        let original = read_index(&index)?;
        let paths = batch
            .selection
            .iter()
            .map(|path| path.change.clone())
            .collect::<Vec<_>>();
        if paths.is_empty() || paths.len() > MAX_ASSISTED_PATHS {
            return Err("The reviewed assisted selection is empty or too large.".into());
        }
        if batch.index != index_digest(original.as_deref())
            || batch.basis != self.whole_basis(worktree, expected, &paths, cancel)?
            || batch.context.as_ref().is_some_and(|context| {
                self.assisted_context(worktree, &paths, cancel)
                    .as_ref()
                    .ok()
                    != Some(context)
            })
        {
            return Err("Selected files or the index changed. Request a new proposal.".into());
        }
        let identity = &batch.attribution.identity;
        if batch.attribution
            != self.commit_attribution(worktree, expected, false, identity, cancel)?
        {
            return Err("Commit identity or signing changed. Request a new proposal.".into());
        }
        let environment = identity_environment(identity, false)?;
        let token = IndexLock::new_token(&index)?;
        let mut journal = AssistedJournal::start(worktree, branch, base, &token, &batch.index)?;
        let index_lock = IndexLock::acquire_with_token(&index, &original, token)?;
        let mut apply = || -> Result<LocalOutcome> {
            // Each cumulative tree is prepared from the same original HEAD and index.
            // Hooks and signing run later on these exact private indexes.
            let mut prepared = Vec::new();
            let mut prepared_bytes = 0;
            let mut included = HashSet::new();
            let mut whole = Vec::new();
            let mut partial = Vec::new();
            let mut split: BTreeMap<usize, desktop_core::PartialSelection> = BTreeMap::new();
            let ids = (0..paths.len()).map(assisted_unit_id).collect::<Vec<_>>();
            let mut previous_tree = self.commit_shape(worktree, base, cancel)?.0;
            for group in batch.plan.groups() {
                for id in &group.whole_changes {
                    let position = ids.iter().position(|known| known == id).ok_or(
                        "The proposal references a change outside the reviewed selection.",
                    )?;
                    if split.contains_key(&position) || !included.insert(position) {
                        return Err("The proposal assigns a selected path more than once.".into());
                    }
                    let path = &batch.selection[position];
                    match &path.partial {
                        Some(selection) if selection.query.path() == &path.change.path => {
                            partial.push(selection.clone());
                        }
                        Some(_) => {
                            return Err(
                                "The reviewed lines do not belong to the selected path.".into()
                            );
                        }
                        None => whole.push(path.change.clone()),
                    }
                }
                for assignment in &group.partial_changes {
                    let position = ids
                        .iter()
                        .position(|id| id == &assignment.change_id)
                        .ok_or(
                            "The proposal references a change outside the reviewed selection.",
                        )?;
                    let candidate = batch
                        .split_candidates
                        .get(position)
                        .and_then(Option::as_ref)
                        .filter(|candidate| candidate.query.path() == &paths[position].path)
                        .ok_or("This change has no reviewed text ranges.")?;
                    if included.contains(&position)
                        || batch.selection[position]
                            .partial
                            .as_ref()
                            .is_some_and(|partial| {
                                partial.query != candidate.query
                                    || partial.reviewed_patch != candidate.reviewed_patch
                                    || partial.lines != candidate.lines
                            })
                    {
                        return Err(
                            "The proposed lines overlap or exceed the selected changes.".into()
                        );
                    }
                    let accumulated =
                        split
                            .entry(position)
                            .or_insert_with(|| desktop_core::PartialSelection {
                                query: candidate.query.clone(),
                                reviewed_patch: candidate.reviewed_patch.clone(),
                                lines: Default::default(),
                            });
                    for range in &assignment.line_ranges {
                        if range.from == 0
                            || range.from > range.to
                            || range.to as usize > candidate.lines.len()
                        {
                            return Err("A proposed range exceeds the reviewed text.".into());
                        }
                        for line in candidate
                            .lines
                            .iter()
                            .skip((range.from - 1) as usize)
                            .take((range.to - range.from + 1) as usize)
                        {
                            if !accumulated.lines.insert(*line) {
                                return Err(
                                    "The proposal assigns the same changed line twice.".into()
                                );
                            }
                        }
                    }
                }
                let basis = CommitBasis(
                    whole
                        .iter()
                        .map(|path| {
                            batch
                                .basis
                                .0
                                .iter()
                                .find(|(known, _)| known == &path.path)
                                .cloned()
                                .ok_or("The proposal was not captured for this path.")
                        })
                        .collect::<std::result::Result<_, _>>()?,
                );
                let intent = CommitIntent {
                    attribution: None,
                    summary: group.message.title.clone(),
                    body: group.message.description.clone().unwrap_or_default(),
                    coauthors: Vec::new(),
                    sign_off: batch.sign_off,
                    amend: false,
                    allow_empty: false,
                    selection: CommitSelection::Working {
                        whole: whole.clone(),
                        basis: Some(basis),
                        partial: partial.iter().chain(split.values()).cloned().collect(),
                        index: WorkingIndex::Clean,
                    },
                };
                let mut step =
                    self.prepare_commit(worktree, expected, &intent, &journal.directory, cancel)?;
                if step.tree == previous_tree || step.original != original {
                    return Err("A proposed commit is empty or the original index changed.".into());
                }
                step.original = None;
                prepared_bytes += fs::metadata(step.temp.path().join("index"))
                    .map_err(|_| "Could not inspect a prepared index.")?
                    .len();
                if prepared_bytes > MAX_PREPARED_INDEX_BYTES {
                    return Err(
                        "The proposal needs too much private index space. Select fewer changes."
                            .into(),
                    );
                }
                previous_tree = step.tree.clone();
                prepared.push(step);
            }
            if included.len() + split.len() != paths.len()
                || split.iter().any(|(position, selected)| {
                    batch.split_candidates[*position]
                        .as_ref()
                        .is_none_or(|candidate| candidate.lines != selected.lines)
                })
            {
                return Err("The proposal does not cover the captured selection.".into());
            }
            let final_step = prepared.last().ok_or("The proposed batch is empty.")?;
            let reconcile = CancelToken::default();
            let branch_ref = format!("refs/heads/{branch}");
            let mut tip = base.clone();
            let owned = |tip: &ObjectId, journal: &AssistedJournal| {
                super::super::operation::external_operation(worktree).is_none()
                    && journal.unchanged()
                    && journal.owns_directory()
                    && fs::symlink_metadata(index.with_extension("lock")).is_ok_and(|metadata| {
                        metadata.is_file() && metadata.len() == index_lock.token.len() as u64
                    })
                    && self.status(worktree, &reconcile).is_ok_and(|status| {
                        status.branch.as_deref() == Some(branch)
                            && status.head.as_ref() == Some(tip)
                    })
                    && read_index(&index)
                        .as_ref()
                        .is_ok_and(|bytes| bytes == &original)
            };
            let context_matches = |cancel: &CancelToken| {
                batch.context.as_ref().is_none_or(|context| {
                    self.assisted_context(worktree, &paths, cancel)
                        .as_ref()
                        .ok()
                        == Some(context)
                })
            };
            let rollback = |tip: &ObjectId, journal: &AssistedJournal, message: String| {
                if !owned(tip, journal) {
                    return LocalOutcome::Inspect(format!(
                        "{message} The branch or index diverged. Inspect History and Changes before retrying."
                    ));
                }
                if tip != base
                    && self
                        .local_command(
                            &worktree.root,
                            &arguments(&[
                                "update-ref",
                                "-m",
                                "desktop: rollback assisted commits",
                                &branch_ref,
                                base.as_str(),
                                tip.as_str(),
                            ]),
                            None,
                            None,
                            &reconcile,
                        )
                        .and_then(checked)
                        .is_err()
                {
                    return LocalOutcome::Inspect(format!(
                        "{message} An assisted commit may remain in History. Inspect the branch before retrying."
                    ));
                }
                LocalOutcome::Refused(message)
            };
            let mut args = arguments(&["commit", "--cleanup=verbatim", "--file=-"]);
            if batch.sign_off {
                args.push("--signoff".into());
            }
            args.push(
                if batch.attribution.sign {
                    "--gpg-sign"
                } else {
                    "--no-gpg-sign"
                }
                .into(),
            );
            for step in &prepared {
                if cancel.is_cancelled()
                    || !owned(&tip, &journal)
                    || !context_matches(cancel)
                    || self
                        .whole_basis(worktree, expected, &paths, cancel)
                        .as_ref()
                        != Ok(&batch.basis)
                    || self
                        .commit_attribution(worktree, expected, false, identity, cancel)
                        .as_ref()
                        != Ok(&batch.attribution)
                {
                    return Ok(rollback(
                        &tip,
                        &journal,
                        "Assisted commit input changed or the run was cancelled.".into(),
                    ));
                }
                let private = step.temp.path().join("index");
                let staged = self.staged_basis(worktree, Some(&private), cancel);
                if staged.is_err() {
                    return Ok(rollback(
                        &tip,
                        &journal,
                        "Could not verify the prepared index.".into(),
                    ));
                }
                let result = self
                    .local_command_with_identity(
                        &worktree.root,
                        &args,
                        Some(&private),
                        Some(step.message.clone()),
                        &environment,
                        cancel,
                    )
                    .and_then(checked);
                if let Err(message) = result {
                    return Ok(rollback(&tip, &journal, message));
                }
                let next = self
                    .status(worktree, &reconcile)
                    .ok()
                    .filter(|status| status.branch.as_deref() == Some(branch))
                    .and_then(|status| status.head);
                let Some(next) = next.filter(|next| {
                    self.commit_shape(worktree, next, &reconcile)
                        .is_ok_and(|(tree, parents)| {
                            tree == step.tree && parents.as_slice() == std::slice::from_ref(&tip)
                        })
                }) else {
                    return Ok(LocalOutcome::Inspect("Git produced unexpected history. The original index was preserved. Inspect the branch before retrying.".into()));
                };
                tip = next;
                let saved_message = self.read(
                    &worktree.root,
                    "assisted commit message",
                    &[
                        "show",
                        "--no-show-signature",
                        "-s",
                        "--format=format:%B",
                        tip.as_str(),
                        "--",
                    ],
                    &reconcile,
                );
                if !saved_message
                    .is_ok_and(|message| reviewed_message_matches(&step.message, &message, batch))
                {
                    return Ok(rollback(
                        &tip,
                        &journal,
                        "A hook changed a reviewed commit message.".into(),
                    ));
                }
                if self.staged_basis(worktree, Some(&private), &reconcile) != staged {
                    return Ok(rollback(
                        &tip,
                        &journal,
                        "A hook changed the private index.".into(),
                    ));
                }
                if !owned(&tip, &journal) {
                    return Ok(LocalOutcome::Inspect("Git state changed after the assisted commit. Inspect History and Changes before retrying.".into()));
                }
                if let Err(error) = journal.record_tip(&tip, None) {
                    return Ok(rollback(&tip, &journal, error));
                }
            }
            if cancel.is_cancelled()
                || !owned(&tip, &journal)
                || !context_matches(&reconcile)
                || self
                    .whole_basis(worktree, expected, &paths, &reconcile)
                    .as_ref()
                    != Ok(&batch.basis)
            {
                return Ok(rollback(
                    &tip,
                    &journal,
                    "Assisted commit input changed before acceptance or the run was cancelled."
                        .into(),
                ));
            }
            let final_index = final_step.temp.path().join("index");
            let final_bytes = match read_index(&final_index) {
                Ok(Some(bytes)) => bytes,
                _ => {
                    return Ok(rollback(
                        &tip,
                        &journal,
                        "Could not verify the index for acceptance.".into(),
                    ));
                }
            };
            let after = index_digest(Some(&final_bytes));
            if let Err(error) = journal.record_tip(&tip, Some(&after)) {
                return Ok(rollback(&tip, &journal, error));
            }
            if !owned(&tip, &journal) || cancel.is_cancelled() {
                return Ok(rollback(
                    &tip,
                    &journal,
                    "The assisted run changed or was cancelled before acceptance.".into(),
                ));
            }
            if let Err(message) =
                index_lock.publish_contents(&index, &original, &final_bytes, &journal.directory)
            {
                return Ok(rollback(&tip, &journal, message));
            }
            if !self.status(worktree, &reconcile).is_ok_and(|status| {
                status.branch.as_deref() == Some(branch) && status.head.as_ref() == Some(&tip)
            }) || !journal.unchanged()
            {
                return Ok(LocalOutcome::Inspect(
                "The branch or recovery record changed after index publication. Inspect History and Changes before retrying.".into(),
            ));
            }
            *receipt = Some(CommitReceipt {
                branch: branch.into(),
                tip,
            });
            Ok(LocalOutcome::Applied(format!(
                "Saved {} assisted commits locally.",
                prepared.len()
            )))
        };
        let outcome = apply().unwrap_or_else(LocalOutcome::Refused);
        drop(index_lock);
        if matches!(outcome, LocalOutcome::Applied(_) | LocalOutcome::Refused(_))
            && let Err(error) = self.reconcile_assisted_cleanup(worktree, &CancelToken::default())
        {
            let detail = match outcome {
                LocalOutcome::Applied(message) | LocalOutcome::Refused(message) => message,
                _ => unreachable!(),
            };
            *receipt = None;
            return Ok(LocalOutcome::Inspect(format!(
                "{detail} Cleanup still needs review. {error}"
            )));
        }
        Ok(outcome)
    }
}

fn selected_text(
    document: &Document,
    selected: &AssistedSelectedPath,
    budget: usize,
) -> Option<String> {
    let [file] = document.files.as_slice() else {
        return None;
    };
    if file.binary
        || document
            .raw()
            .split(|byte| *byte == b'\n')
            .take_while(|line| !line.starts_with(b"@@ "))
            .any(|line| {
                (line.starts_with(b"index ") || line.windows(6).any(|part| part == b" mode "))
                    && line.ends_with(b" 120000")
            })
    {
        return None;
    }
    let mut text = String::new();
    for id in document.changed_lines() {
        if selected
            .partial
            .as_ref()
            .is_some_and(|partial| !partial.lines.contains(&id))
        {
            continue;
        }
        let line = document.line(id)?;
        let content = std::str::from_utf8(document.content(line)).ok()?;
        if content
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\t' | '\r'))
            || text.len().saturating_add(content.len()).saturating_add(2) > budget
        {
            return None;
        }
        text.push(if line.kind == Kind::Added { '+' } else { '-' });
        text.push_str(content);
        text.push('\n');
    }
    (!text.is_empty()).then_some(text)
}

fn reviewed_message_matches(expected: &[u8], actual: &[u8], batch: &AssistedCommitBatch) -> bool {
    if actual == expected {
        return true;
    }
    if !batch.sign_off {
        return false;
    }
    let committer = &batch.attribution.committer;
    let signoff = format!("Signed-off-by: {} <{}>\n", committer.name, committer.email);
    actual
        .strip_suffix(signoff.as_bytes())
        .is_some_and(|body| body == expected || body.strip_suffix(b"\n") == Some(expected))
}
