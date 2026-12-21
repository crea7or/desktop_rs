use super::*;

impl Git {
    pub fn review_history_edit(
        &self,
        worktree: &Worktree,
        edit: &HistoryEdit,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        self.expect_local(worktree, expected, cancel)?;
        if !expected.changes.is_empty() {
            return Err("Commit or stash changes before editing history.".into());
        }
        let branch = expected
            .branch
            .clone()
            .ok_or("Switch to a local branch first.")?;
        let head = expected.head.clone().ok_or("This branch has no commits.")?;
        if worktree.shallow {
            return Err("History editing requires complete local ancestry.".into());
        }
        let upstream = if expected.upstream.is_some() {
            let name = self
                .read(
                    &worktree.root,
                    "resolve the reviewed upstream",
                    &["rev-parse", "--symbolic-full-name", "@{upstream}"],
                    cancel,
                )
                .map_err(|_| "Fetch the upstream before editing this branch.")?;
            Some(
                self.refs(worktree, cancel)
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|reference| {
                        reference.name.as_bytes() == name.trim_ascii_end()
                            && reference.name.starts_with("refs/remotes/")
                            && reference.symbolic_target.is_none()
                    })
                    .ok_or("History editing needs a direct remote-tracking branch.")?,
            )
        } else {
            None
        };
        let (selected, anchor) = match edit {
            HistoryEdit::Squash { commits, onto } => (commits, Some(onto)),
            HistoryEdit::Reorder { commits, before } => (commits, before.as_ref()),
        };
        let selection: HashSet<_> = selected.iter().collect();
        if selection.is_empty()
            || selection.len() != selected.len()
            || anchor.is_some_and(|id| selection.contains(id))
        {
            return Err("Choose distinct commits and an unselected destination.".into());
        }
        let limit = format!("--max-count={}", LIMIT + 1);
        let output = self
            .read(
                &worktree.root,
                "read editable history",
                &["rev-list", "--first-parent", &limit, head.as_str(), "--"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let recent: Vec<_> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                ObjectId::parse(line, worktree.object_format)
                    .ok_or("Git returned an invalid history commit.")
            })
            .collect::<std::result::Result<_, _>>()?;
        let position =
            |id: &ObjectId| {
                recent.iter().position(|commit| commit == id)
            .filter(|index| *index < LIMIT)
            .ok_or("Choose commits in the latest 32 commits on the current first-parent history.")
            };
        let oldest = selected
            .iter()
            .chain(anchor)
            .map(position)
            .collect::<std::result::Result<Vec<_>, _>>()?
            .into_iter()
            .max()
            .expect("review has a selection");
        let base = recent
            .get(oldest + 1)
            .ok_or("History editing needs a retained parent. Choose commits after the root.")?;
        let original: Vec<_> = recent[..=oldest].iter().rev().cloned().collect();
        let current_ref = format!("refs/heads/{branch}");
        let mut published = 0;
        let mut parent = base;
        for commit in &original {
            let (_, parents) = self.commit_shape(worktree, commit, cancel)?;
            if parents.as_slice() != std::slice::from_ref(parent) {
                return Err("Choose a linear history range without merge commits.".into());
            }
            let references = self.publication_refs(worktree, commit, cancel)?;
            for name in references
                .split(|byte| *byte == b'\n')
                .filter(|name| !name.is_empty())
            {
                if name == current_ref.as_bytes() {
                    continue;
                }
                if upstream
                    .as_ref()
                    .is_some_and(|reference| reference.name.as_bytes() == name)
                {
                    published += 1;
                } else {
                    return Err("A different branch, tag, or retained published history contains the selected range.".into());
                }
            }
            parent = commit;
        }
        let publication = upstream
            .filter(|_| published > 0)
            .map(|reference| HistoryPublication {
                upstream_tip: reference.object,
                affected_commits: published,
            });

        let (moving, mut ordered): (Vec<_>, Vec<_>) = original
            .iter()
            .cloned()
            .partition(|id| selection.contains(id));
        let destination = anchor
            .map(|id| {
                ordered
                    .iter()
                    .position(|commit| commit == id)
                    .expect("validated destination is unselected")
            })
            .unwrap_or(ordered.len());
        let squash = match edit {
            HistoryEdit::Squash { onto, .. } => {
                let mut group = moving;
                let anchor_index = original.iter().position(|id| id == onto).unwrap();
                let insert = original[..anchor_index]
                    .iter()
                    .filter(|id| selection.contains(id))
                    .count();
                group.insert(insert, ordered.remove(destination));
                let end = destination + group.len();
                ordered.splice(destination..destination, group);
                destination..end
            }
            HistoryEdit::Reorder { .. } => {
                ordered.splice(destination..destination, moving);
                if ordered == original {
                    return Err("The commits are already in that order.".into());
                }
                0..0
            }
        };
        let review = ReplayReview {
            kind: ReplayKind::Rebase,
            branch,
            head,
            commits: ordered,
            rebase: Some(RebaseBasis {
                fork: base.clone(),
                onto: base.clone(),
                mode: RebaseMode::Linear,
            }),
            history: Some(HistoryBasis {
                squash,
                publication,
            }),
            return_to: None,
        };
        let affected = self.replay_paths(worktree, &review, cancel)?;
        self.reject_ignored_overlap(worktree, &affected, cancel)?;
        self.expect_local(worktree, expected, cancel)?;
        Ok(review)
    }

    pub(in crate::local) fn run_history_edit(
        &self,
        worktree: &Worktree,
        expected: &Status,
        edit: &HistoryEdit,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_history_edit(worktree, edit, expected, cancel) {
            Ok(current) if &current == review => {}
            Ok(_) => return LocalOutcome::Refused("The reviewed history changed.".into()),
            Err(message) => return LocalOutcome::Refused(message),
        }
        let (Some(base), Some(history)) = (&review.rebase, &review.history) else {
            return LocalOutcome::Refused("Review the history edit before applying it.".into());
        };
        let recovery = format!("refs/desktop-native/history/{}", review.head.as_str());
        let saved = self
            .local_command(
                &worktree.root,
                &arguments(&[
                    "update-ref",
                    "--no-deref",
                    &recovery,
                    review.head.as_str(),
                    review.head.as_str(),
                ]),
                None,
                None,
                cancel,
            )
            .and_then(checked);
        if saved.is_err() {
            let zero = "0".repeat(review.head.as_str().len());
            if let Err(message) = self
                .local_command(
                    &worktree.root,
                    &arguments(&[
                        "update-ref",
                        "--no-deref",
                        &recovery,
                        review.head.as_str(),
                        &zero,
                    ]),
                    None,
                    None,
                    cancel,
                )
                .and_then(checked)
            {
                return LocalOutcome::Refused(message);
            }
        }
        if let Err(message) = record_owner(worktree, review)
            .and_then(|()| self.expect_local(worktree, expected, cancel))
        {
            return LocalOutcome::Refused(message);
        }
        let todo = review
            .commits
            .iter()
            .enumerate()
            .map(|(index, id)| format!("{} {}\n", history_command(history, index), id.as_str()))
            .collect::<String>();
        let result = self.replay_command_with_todo(
            worktree,
            &[
                "rebase",
                "--interactive",
                "--force-rebase",
                "--no-autostash",
                "--no-autosquash",
                "--no-fork-point",
                "--no-rebase-merges",
                "--no-update-refs",
                "--reapply-cherry-picks",
                "--empty=keep",
                "--onto",
                base.onto.as_str(),
                base.fork.as_str(),
            ],
            Some(&todo),
            cancel,
        );
        self.finish_replay(worktree, review, result, false)
    }
}
