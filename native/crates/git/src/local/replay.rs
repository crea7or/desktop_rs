use super::{Git, Result, arguments, checked, inspect_operation, read_limited};
use desktop_core::{
    BranchPosition, CancelToken, ChangeKind, CherryPickDestination, CommitBasis, GitPath,
    HistoryBasis, HistoryEdit, HistoryPublication, LocalOutcome, ObjectId, OperationDetails,
    OperationKind, OperationPhase, OperationStep, OperationStepReview, RebaseBasis, RebaseMode,
    Reference, ReplayKind, ReplayReview, Status, Worktree,
};
use std::{collections::HashSet, fs, io::Write, path::PathBuf};

pub(super) const OWNER: &str = "desktop-native-replay";
const LIMIT: usize = 32;

mod destination;
mod history;

fn command(kind: ReplayKind) -> &'static str {
    match kind {
        ReplayKind::CherryPick => "cherry-pick",
        ReplayKind::Revert => "revert",
        ReplayKind::Rebase => "rebase",
    }
}

fn operation_kind(kind: ReplayKind) -> OperationKind {
    match kind {
        ReplayKind::CherryPick => OperationKind::CherryPick,
        ReplayKind::Revert => OperationKind::Revert,
        ReplayKind::Rebase => OperationKind::Rebase,
    }
}

fn owner_path(worktree: &Worktree) -> PathBuf {
    worktree.git_dir.join(OWNER)
}

fn read_owner(worktree: &Worktree) -> Result<Option<ReplayReview>> {
    let Some(bytes) = read_limited(&owner_path(worktree), 8192)? else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| "The replay record is unreadable.")?;
    let lines: Vec<_> = text.lines().collect();
    let ["1", kind, branch, head, commits @ ..] = lines.as_slice() else {
        return Err("The native replay record has an unsupported format.".into());
    };
    let kind = match *kind {
        "cherry-pick" => ReplayKind::CherryPick,
        "revert" => ReplayKind::Revert,
        "rebase" => ReplayKind::Rebase,
        _ => return Err("The recorded history operation is unsupported.".into()),
    };
    let parse = |value: &str| {
        ObjectId::parse(value.as_bytes(), worktree.object_format)
            .ok_or("The replay record contains an invalid commit ID.")
    };
    let (rebase, mut commits) = if kind == ReplayKind::Rebase {
        let [fork, onto, rest @ ..] = commits else {
            return Err("The native rebase record is incomplete.".into());
        };
        let (mode, commits) = match rest {
            ["mode interactive", commits @ ..] => (RebaseMode::Interactive, commits),
            ["mode preserve", commits @ ..] => (RebaseMode::PreserveMerges, commits),
            _ => (RebaseMode::Linear, rest),
        };
        (
            Some(RebaseBasis {
                fork: parse(fork)?,
                onto: parse(onto)?,
                mode,
            }),
            commits,
        )
    } else {
        (None, commits)
    };
    let history = if let Some(fields) = commits
        .first()
        .and_then(|line| line.strip_prefix("history "))
    {
        let fields: Vec<_> = fields.split_ascii_whitespace().collect();
        let [start, end, publication @ ..] = fields.as_slice() else {
            return Err("The history record is incomplete.".into());
        };
        let start: usize = start.parse().map_err(|_| "Invalid history squash start.")?;
        let end: usize = end.parse().map_err(|_| "Invalid history squash end.")?;
        commits = &commits[1..];
        if kind != ReplayKind::Rebase || start > end || end > commits.len() || end == start + 1 {
            return Err("The history squash range is invalid.".into());
        }
        let publication = match publication {
            [] => None,
            [tip, count] => {
                let affected_commits: usize =
                    count.parse().map_err(|_| "Invalid publication count.")?;
                if affected_commits == 0 || affected_commits > commits.len() {
                    return Err("The published history range is invalid.".into());
                }
                Some(HistoryPublication {
                    upstream_tip: parse(tip)?,
                    affected_commits,
                })
            }
            _ => return Err("The history record has an invalid publication summary.".into()),
        };
        Some(HistoryBasis {
            squash: start..end,
            publication,
        })
    } else {
        None
    };
    let return_to = if let Some(fields) = commits
        .first()
        .and_then(|line| line.strip_prefix("return "))
    {
        let (branch, head) = fields
            .split_once(' ')
            .ok_or("The replay return record is incomplete.")?;
        if kind != ReplayKind::CherryPick
            || branch.is_empty()
            || branch.chars().any(char::is_whitespace)
        {
            return Err("The replay return branch is invalid.".into());
        }
        commits = &commits[1..];
        Some(BranchPosition {
            branch: branch.to_owned(),
            head: parse(head)?,
        })
    } else {
        None
    };
    if commits.is_empty()
        || commits.len() > LIMIT
        || branch.is_empty()
        || branch.chars().any(char::is_control)
    {
        return Err("The native replay record is invalid.".into());
    }
    Ok(Some(ReplayReview {
        kind,
        branch: (*branch).to_owned(),
        head: parse(head)?,
        commits: commits
            .iter()
            .map(|commit| parse(commit))
            .collect::<std::result::Result<_, _>>()?,
        rebase,
        history,
        return_to,
    }))
}

fn remove_owner(worktree: &Worktree, expected: &ReplayReview) -> Result<()> {
    if read_owner(worktree)?.as_ref() != Some(expected) {
        return Err("The replay record changed and was left in place.".into());
    }
    fs::remove_file(owner_path(worktree))
        .map_err(|_| "Git finished, but the native replay record could not be removed.".into())
}

fn record_owner(worktree: &Worktree, review: &ReplayReview) -> Result<()> {
    if read_owner(worktree)?.is_some() {
        return Err("Review and clear the previous native replay record first.".into());
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(owner_path(worktree))
        .map_err(|_| "The native replay record could not be reserved.")?;
    writeln!(
        file,
        "1\n{}\n{}\n{}",
        command(review.kind),
        review.branch,
        review.head.as_str()
    )
    .and_then(|()| {
        if let Some(rebase) = &review.rebase {
            writeln!(file, "{}\n{}", rebase.fork.as_str(), rebase.onto.as_str())?;
            match rebase.mode {
                RebaseMode::Linear => {}
                RebaseMode::Interactive => writeln!(file, "mode interactive")?,
                RebaseMode::PreserveMerges => writeln!(file, "mode preserve")?,
            }
        }
        if let Some(history) = &review.history {
            write!(
                file,
                "history {} {}",
                history.squash.start, history.squash.end
            )?;
            if let Some(publication) = &history.publication {
                write!(
                    file,
                    " {} {}",
                    publication.upstream_tip.as_str(),
                    publication.affected_commits
                )?;
            }
            writeln!(file)?;
        }
        if let Some(position) = &review.return_to {
            writeln!(
                file,
                "return {} {}",
                position.branch,
                position.head.as_str()
            )?;
        }
        for commit in &review.commits {
            writeln!(file, "{}", commit.as_str())?;
        }
        file.sync_all()
    })
    .map_err(|_| {
        "Could not persist the native replay record. Inspect the repository before retrying.".into()
    })
}

fn matches_owner(
    worktree: &Worktree,
    owner: &ReplayReview,
    status: &Status,
    operation: &OperationDetails,
) -> bool {
    if let Some(rebase) = &owner.rebase {
        let recorded_branch = format!("refs/heads/{}", owner.branch);
        let branch_matches = read_limited(&worktree.git_dir.join("rebase-merge/head-name"), 1024)
            .is_ok_and(|content| {
                content.is_some_and(|bytes| bytes.trim_ascii_end() == recorded_branch.as_bytes())
            });
        return operation.kind == OperationKind::Rebase
            && branch_matches
            && status
                .branch
                .as_ref()
                .is_none_or(|branch| *branch == owner.branch)
            && operation.original_head.as_ref() == Some(&owner.head)
            && operation.onto.as_ref() == Some(&rebase.onto)
            && (owner.history.is_none() && rebase.mode == RebaseMode::Linear
                || rebase.mode == RebaseMode::PreserveMerges
                    && merge_todo_matches(worktree, owner)
                || history_todo_matches(worktree, owner))
            && operation
                .commits
                .iter()
                .all(|commit| owner.commits.contains(commit));
    }
    operation.kind == operation_kind(owner.kind)
        && status.branch.as_ref() == Some(&owner.branch)
        && if owner.commits.len() == 1 {
            status.head.as_ref() == Some(&owner.head) && operation.commits == owner.commits
        } else {
            operation.original_head.as_ref() == Some(&owner.head)
                && replay_step_index(worktree, owner, operation).is_some()
        }
}

fn history_command(basis: &HistoryBasis, index: usize) -> &'static str {
    if basis.squash.contains(&index) && index != basis.squash.start {
        "squash"
    } else {
        "pick"
    }
}

fn history_todo_matches(worktree: &Worktree, owner: &ReplayReview) -> bool {
    let files = ["rebase-merge/done", "rebase-merge/git-rebase-todo"];
    let mut actual = Vec::new();
    for file in files {
        let Ok(Some(bytes)) = read_limited(&worktree.git_dir.join(file), 64 * 1024) else {
            return false;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return false;
        };
        for fields in text.lines().map(str::split_ascii_whitespace) {
            let mut fields = fields;
            let Some(action) = fields.next() else {
                continue;
            };
            if action.starts_with('#') {
                continue;
            }
            let Some(hash) = fields.next() else {
                return false;
            };
            actual.push((action.to_owned(), hash.to_owned()));
        }
    }
    actual.len() == owner.commits.len()
        && actual
            .iter()
            .zip(&owner.commits)
            .enumerate()
            .all(|(index, ((action, hash), commit))| {
                let command = owner
                    .history
                    .as_ref()
                    .map_or("pick", |basis| history_command(basis, index));
                (action == command || (action.len() == 1 && command.starts_with(action)))
                    && commit.as_str().starts_with(hash)
                    && owner
                        .commits
                        .iter()
                        .filter(|id| id.as_str().starts_with(hash))
                        .count()
                        == 1
            })
}

fn merge_todo_matches(worktree: &Worktree, owner: &ReplayReview) -> bool {
    let mut seen = HashSet::new();
    for path in ["rebase-merge/done", "rebase-merge/git-rebase-todo"] {
        let Ok(Some(bytes)) = read_limited(&worktree.git_dir.join(path), 64 * 1024) else {
            return false;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            return false;
        };
        for line in text.lines() {
            let mut fields = line.split_ascii_whitespace();
            let hash = match fields.next() {
                None => continue,
                Some(field) if field.starts_with('#') => continue,
                Some("label" | "l" | "reset" | "t") if fields.next().is_some() => continue,
                Some("pick" | "p") => fields.next(),
                Some("merge" | "m") if fields.next() == Some("-C") => fields.next(),
                _ => return false,
            };
            let Some(hash) = hash else { return false };
            let mut matches = owner
                .commits
                .iter()
                .filter(|id| id.as_str().starts_with(hash));
            let Some(id) = matches.next() else {
                return false;
            };
            if matches.next().is_some() || !seen.insert(id) {
                return false;
            }
        }
    }
    seen.len() == owner.commits.len()
}

fn replay_step_index(
    worktree: &Worktree,
    owner: &ReplayReview,
    operation: &OperationDetails,
) -> Option<usize> {
    let todo = read_limited(&worktree.git_dir.join("sequencer/todo"), 64 * 1024).ok()??;
    let action = if owner.kind == ReplayKind::CherryPick {
        "pick"
    } else {
        "revert"
    };
    let pending: Vec<_> = std::str::from_utf8(&todo)
        .ok()?
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .map(|line| {
            let mut fields = line.split_ascii_whitespace();
            if fields.next()? != action {
                return None;
            }
            let hash = fields.next()?;
            let mut matches = owner
                .commits
                .iter()
                .enumerate()
                .filter(|(_, id)| id.as_str().starts_with(hash));
            let (index, _) = matches.next()?;
            matches.next().is_none().then_some(index)
        })
        .collect::<Option<_>>()?;
    let first = *pending.first()?;
    if !pending.iter().copied().eq(first..owner.commits.len())
        || operation
            .commits
            .first()
            .is_some_and(|commit| *commit != owner.commits[first])
    {
        return None;
    }
    Some(first)
}

pub(super) fn replay_progress(
    worktree: &Worktree,
    status: &Status,
    operation: &OperationDetails,
) -> Option<(u32, u32)> {
    let owner = read_owner(worktree).ok()??;
    if !matches_owner(worktree, &owner, status, operation) {
        return None;
    }
    let first = if owner.commits.len() == 1 {
        0
    } else {
        replay_step_index(worktree, &owner, operation)?
    };
    Some((first as u32 + 1, owner.commits.len() as u32))
}

pub(super) fn owns_replay(
    worktree: &Worktree,
    status: &Status,
    operation: &OperationDetails,
) -> bool {
    read_owner(worktree).is_ok_and(|owner| {
        owner.is_some_and(|owner| matches_owner(worktree, &owner, status, operation))
    })
}

pub(super) fn replay_is_empty(status: &Status) -> bool {
    status
        .changes
        .iter()
        .all(|change| change.kind == ChangeKind::Untracked)
}

pub(super) fn replay_skip_available(worktree: &Worktree, status: &Status) -> bool {
    read_owner(worktree).ok().flatten().is_some_and(|owner| {
        owner.history.is_none()
            && owner
                .rebase
                .as_ref()
                .is_none_or(|basis| basis.mode != RebaseMode::PreserveMerges)
    }) && (replay_is_empty(status)
        || super::recursive_pull::pending_gitlinks_only(worktree, status))
}

impl Git {
    pub fn review_rebase(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        self.review_rebase_with_policy(worktree, source, expected, None, cancel)
    }

    pub(super) fn review_rebase_with_policy(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        pull_mode: Option<RebaseMode>,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        self.expect_local(worktree, expected, cancel)?;
        self.review_rebase_graph(worktree, source, expected, pull_mode, cancel)
    }

    pub(super) fn review_rebase_graph(
        &self,
        worktree: &Worktree,
        source: &Reference,
        expected: &Status,
        pull_mode: Option<RebaseMode>,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        let merge = self.review_merge_graph(worktree, source, expected, cancel)?;
        if merge.relation != desktop_core::MergeRelation::Diverged {
            return Err("The branches do not require replay. Use Merge for a fast-forward.".into());
        }
        let branch = expected
            .branch
            .clone()
            .ok_or("Switch to a branch before rebasing.")?;
        let range = format!("{}..{}", merge.base.as_str(), merge.head.as_str());
        let listed = self
            .read(
                &worktree.root,
                "read rebase commits",
                &["rev-list", "--reverse", "--topo-order", &range, "--"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        let commits: Vec<_> = listed
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                ObjectId::parse(line, worktree.object_format)
                    .ok_or("Git returned an invalid rebase commit.")
            })
            .collect::<std::result::Result<_, _>>()?;
        if commits.is_empty() || commits.len() > LIMIT {
            return Err("Choose a range of up to 32 unpublished commits to rebase.".into());
        }
        let mode = pull_mode.unwrap_or(RebaseMode::Linear);
        let mut previous = &merge.base;
        for id in &commits {
            let (_, parents) = self.commit_shape(worktree, id, cancel)?;
            let valid_graph = if mode == RebaseMode::PreserveMerges {
                !parents.is_empty()
                    && parents
                        .iter()
                        .all(|parent| parent == &merge.base || commits.contains(parent))
            } else {
                parents.as_slice() == std::slice::from_ref(previous)
            };
            let unpublished = if mode == RebaseMode::PreserveMerges && !worktree.shallow {
                self.publication_refs(worktree, id, cancel)?
                    .split(|byte| *byte == b'\n')
                    .all(|name| name.is_empty() || name.starts_with(b"refs/heads/"))
            } else {
                self.local_only(worktree, expected, id, cancel)?
            };
            if !valid_graph || (pull_mode.is_none() && expected.upstream.is_some()) || !unpublished
            {
                return Err(
                    "Rebase requires unpublished commits in the supported branch graph.".into(),
                );
            }
            if pull_mode.is_some() {
                for parent in &parents {
                    self.check_pull_paths(worktree, parent, id, cancel)?;
                }
            }
            previous = id;
        }
        let review = ReplayReview {
            kind: ReplayKind::Rebase,
            branch,
            head: merge.head,
            commits,
            rebase: Some(RebaseBasis {
                fork: merge.base,
                onto: source.object.clone(),
                mode,
            }),
            history: None,
            return_to: None,
        };
        let affected = self.replay_paths(worktree, &review, cancel)?;
        self.reject_ignored_overlap(worktree, &affected, cancel)?;
        self.expect_git_state(worktree, expected, cancel)?;
        Ok(review)
    }

    pub(super) fn run_rebase(
        &self,
        worktree: &Worktree,
        expected: &Status,
        source: &Reference,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        self.run_rebase_with_policy(worktree, expected, source, review, None, cancel)
    }

    pub(super) fn run_rebase_with_policy(
        &self,
        worktree: &Worktree,
        expected: &Status,
        source: &Reference,
        review: &ReplayReview,
        pull_mode: Option<RebaseMode>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_rebase_with_policy(worktree, source, expected, pull_mode, cancel) {
            Ok(current) if &current == review => {}
            Ok(_) => return LocalOutcome::Refused("The reviewed rebase changed.".into()),
            Err(message) => return LocalOutcome::Refused(message),
        }
        self.start_reviewed_rebase(worktree, expected, review, cancel)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_pull_rebase(
        &self,
        worktree: &Worktree,
        expected: &Status,
        source: &Reference,
        review: &ReplayReview,
        order: &[ObjectId],
        identity: super::NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let Some(branch) = expected.branch.as_deref() else {
            return LocalOutcome::Refused("Switch to the reviewed branch first.".into());
        };
        if self.pull_strategy(worktree, expected, branch, cancel)
            != Ok(desktop_core::PullStrategy::InteractiveRebase)
            || !self
                .read(
                    &worktree.root,
                    "verify interactive pull upstream",
                    &["rev-parse", "--symbolic-full-name", "@{upstream}"],
                    cancel,
                )
                .is_ok_and(|name| name.trim_ascii_end() == source.name.as_bytes())
        {
            return LocalOutcome::Refused(
                "The Pull strategy or upstream changed. Review Pull again.".into(),
            );
        }
        match self.review_rebase_with_policy(
            worktree,
            source,
            expected,
            Some(RebaseMode::Interactive),
            cancel,
        ) {
            Ok(current) if &current == review => {}
            Ok(_) => {
                return LocalOutcome::Refused("The reviewed interactive rebase changed.".into());
            }
            Err(message) => return LocalOutcome::Refused(message),
        }
        if order.len() != review.commits.len()
            || order.iter().collect::<HashSet<_>>() != review.commits.iter().collect()
        {
            return LocalOutcome::Refused("Enter every reviewed commit exactly once.".into());
        }
        let mut plan = review.clone();
        plan.commits = order.to_vec();
        match self.rebase_initialized_submodules(worktree, expected, &plan, identity, cancel) {
            Ok(Some(outcome)) => return outcome,
            Err(message) => return LocalOutcome::Refused(message),
            Ok(None) => {}
        }
        self.start_reviewed_rebase(worktree, expected, &plan, cancel)
    }

    pub(super) fn start_reviewed_rebase(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let Some(rebase) = &review.rebase else {
            return LocalOutcome::Refused("The rebase target was not reviewed.".into());
        };
        if let Err(message) = record_owner(worktree, review)
            .and_then(|()| self.expect_git_state(worktree, expected, cancel))
        {
            return LocalOutcome::Refused(message);
        }
        let todo = (rebase.mode == RebaseMode::Interactive).then(|| {
            review
                .commits
                .iter()
                .map(|id| format!("pick {}\n", id.as_str()))
                .collect::<String>()
        });
        let result = self.replay_command_with_todo(
            worktree,
            &[
                "rebase",
                if rebase.mode == RebaseMode::Interactive {
                    "--interactive"
                } else {
                    "--merge"
                },
                "--no-autostash",
                "--no-autosquash",
                "--no-fork-point",
                if rebase.mode == RebaseMode::PreserveMerges {
                    "--rebase-merges=rebase-cousins"
                } else {
                    "--no-rebase-merges"
                },
                "--no-update-refs",
                "--reapply-cherry-picks",
                if rebase.mode == RebaseMode::PreserveMerges {
                    "--empty=keep"
                } else {
                    "--empty=stop"
                },
                "--onto",
                rebase.onto.as_str(),
                rebase.fork.as_str(),
            ],
            todo.as_deref(),
            cancel,
        );
        self.finish_replay(worktree, review, result, false)
    }

    pub fn review_replay(
        &self,
        worktree: &Worktree,
        kind: ReplayKind,
        commits: &[ObjectId],
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<ReplayReview> {
        self.expect_local(worktree, expected, cancel)?;
        if !expected.changes.is_empty() {
            return Err("Start the history operation from a clean working tree.".into());
        }
        let branch = expected
            .branch
            .clone()
            .ok_or("Switch to a branch before replaying commits.")?;
        let head = expected
            .head
            .clone()
            .ok_or("The current branch has no commits.")?;
        if kind == ReplayKind::Rebase
            || commits.is_empty()
            || commits.len() > LIMIT
            || (kind == ReplayKind::Revert && commits.len() != 1)
            || commits.iter().collect::<HashSet<_>>().len() != commits.len()
        {
            return Err(
                "Select up to 32 distinct commits to cherry-pick, or one commit to revert.".into(),
            );
        }
        let review = ReplayReview {
            kind,
            branch,
            head,
            commits: commits.to_vec(),
            rebase: None,
            history: None,
            return_to: None,
        };
        let affected = self.replay_paths(worktree, &review, cancel)?;
        self.reject_ignored_overlap(worktree, &affected, cancel)?;
        self.expect_local(worktree, expected, cancel)?;
        Ok(review)
    }

    pub(super) fn run_replay(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_replay(worktree, review.kind, &review.commits, expected, cancel) {
            Ok(current) if &current == review => {}
            Ok(_) => {
                return LocalOutcome::Refused("The reviewed history operation changed.".into());
            }
            Err(message) => return LocalOutcome::Refused(message),
        }
        if let Err(message) = record_owner(worktree, review)
            .and_then(|()| self.expect_local(worktree, expected, cancel))
        {
            return LocalOutcome::Refused(message);
        }
        self.start_replay(worktree, review, cancel)
    }

    fn start_replay(
        &self,
        worktree: &Worktree,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let mut args = vec![command(review.kind), "--no-edit"];
        if review.kind == ReplayKind::CherryPick {
            args.push("--empty=stop");
        }
        args.push("--");
        args.extend(review.commits.iter().map(ObjectId::as_str));
        let result = self.replay_command(worktree, &args, cancel);
        self.finish_replay(worktree, review, result, false)
    }

    pub(super) fn review_replay_step(
        &self,
        worktree: &Worktree,
        step: &OperationStep,
        operation: &OperationDetails,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<OperationStepReview> {
        let owner = read_owner(worktree)?.filter(|owner| matches_owner(worktree, owner, expected, operation))
            .ok_or("Continue this external history operation in Git. The native app has no matching replay record.")?;
        if !matches!(step, OperationStep::Abort)
            && let Some(basis) = &owner.rebase
            && basis.mode == RebaseMode::PreserveMerges
        {
            self.verify_merge_todo(worktree, &owner, basis, cancel)?;
        }
        let validate = || -> Result<()> {
            let status = self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?;
            if &status != expected
                || inspect_operation(worktree, &status).as_ref() != Some(operation)
                || !matches!(
                    operation.phase,
                    OperationPhase::Conflicts | OperationPhase::AwaitingContinuation
                )
            {
                return Err(
                    "The history operation changed. Review the current state again.".into(),
                );
            }
            Ok(())
        };
        validate()?;
        let nested = self.recursive_operation_paths(worktree, expected, operation, cancel)?;
        if !matches!(step, OperationStep::Stage(_)) {
            let affected = self.replay_paths(worktree, &owner, cancel)?;
            self.reject_ignored_overlap(worktree, &affected, cancel)?;
            if expected.changes.iter().any(|change| {
                if change.kind == ChangeKind::Untracked {
                    affected.contains(&change.path)
                } else {
                    !affected.contains(&change.path)
                        || change
                            .original
                            .as_ref()
                            .is_some_and(|path| !affected.contains(path))
                }
            }) {
                return Err("Unrelated edits or overlapping untracked files need to be preserved in Git before proceeding.".into());
            }
        }
        let files = match step {
            OperationStep::Stage(path) => {
                let change = expected
                    .changes
                    .iter()
                    .find(|change| {
                        change.path == *path
                            && change.kind == ChangeKind::Conflicted
                            && change.submodule.is_none()
                    })
                    .ok_or("The selected file no longer has a supported conflict.")?;
                self.whole_basis(worktree, expected, std::slice::from_ref(change), cancel)?
            }
            OperationStep::Continue => {
                if operation.conflicts > 0
                    || expected.changes.iter().any(|change| {
                        change.kind != ChangeKind::Untracked
                            && change.worktree != b'.'
                            && !nested.contains(&change.path)
                    })
                {
                    return Err("Resolve and stage the conflict files before continuing.".into());
                }
                if owner.history.is_none()
                    && !owner
                        .rebase
                        .as_ref()
                        .is_some_and(|basis| basis.mode == RebaseMode::PreserveMerges)
                    && expected.changes.iter().all(|change| {
                        change.kind == ChangeKind::Untracked
                            || change.index == b'.' && nested.contains(&change.path)
                    })
                {
                    return Err(
                        "This step has no changes to commit. Review and use Skip current commit."
                            .into(),
                    );
                }
                CommitBasis(Vec::new())
            }
            OperationStep::Skip => {
                if owner.history.is_some() || !operation.skip_available {
                    return Err("Skip is available once the stopped commit has no remaining tracked changes.".into());
                }
                CommitBasis(Vec::new())
            }
            OperationStep::Abort => {
                let changed: Vec<_> = expected
                    .changes
                    .iter()
                    .filter(|change| {
                        change.kind != ChangeKind::Untracked && !nested.contains(&change.path)
                    })
                    .cloned()
                    .collect();
                self.whole_basis(worktree, expected, &changed, cancel)?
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

    pub(super) fn run_replay_step(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &OperationStepReview,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match self.review_replay_step(worktree, &review.step, &review.operation, expected, cancel) {
            Ok(current) if &current == review => {}
            Ok(_) => {
                return LocalOutcome::Refused(
                    "The index or the reviewed resolution changed.".into(),
                );
            }
            Err(message) => return LocalOutcome::Refused(message),
        }
        let owner = match read_owner(worktree) {
            Ok(Some(owner)) if matches_owner(worktree, &owner, expected, &review.operation) => {
                owner
            }
            _ => return LocalOutcome::Refused("The native replay record changed.".into()),
        };
        let option = match &review.step {
            OperationStep::Stage(path) => {
                return self.stage_operation_resolution(worktree, path, cancel);
            }
            OperationStep::Continue => "--continue",
            OperationStep::Skip => "--skip",
            OperationStep::Abort => "--abort",
        };
        let result = self.replay_command(worktree, &[command(owner.kind), option], cancel);
        self.finish_replay(worktree, &owner, result, option == "--abort")
    }

    fn finish_replay(
        &self,
        worktree: &Worktree,
        owner: &ReplayReview,
        result: Result<()>,
        aborted: bool,
    ) -> LocalOutcome {
        let cancel = CancelToken::default();
        let Ok(status) = self.status(worktree, &cancel) else {
            return LocalOutcome::Inspect(
                "Refresh the repository to inspect the result of the history operation.".into(),
            );
        };
        if let Some(operation) = inspect_operation(worktree, &status) {
            if matches_owner(worktree, owner, &status, &operation) {
                let detail = if operation.conflicts > 0 {
                    "Review the conflicting files in Changes and mark each resolution."
                } else if operation.skip_available {
                    "The stopped commit has no tracked changes. Review Skip current commit."
                } else {
                    "Review the current state before continuing in Changes."
                };
                return LocalOutcome::Inspect(format!("{} paused. {detail}", owner.label()));
            }
            return LocalOutcome::Inspect(
                "Git reported a different active operation. The replay record was left in place."
                    .into(),
            );
        }
        if let Err(message) = result {
            return LocalOutcome::Inspect(message);
        }
        if status.branch.as_ref() != Some(&owner.branch)
            || !(replay_is_empty(&status)
                || self.recursive_rebase_parent_ready(worktree, &status, owner))
        {
            return LocalOutcome::Inspect(
                "The worktree changed unexpectedly during the history operation.".into(),
            );
        }
        let Some(tip) = status.head.as_ref() else {
            return LocalOutcome::Inspect(
                "Git did not report a branch tip after the history operation.".into(),
            );
        };
        let verified = if aborted {
            tip == &owner.head
        } else if let Some(rebase) = &owner.rebase
            && rebase.mode == RebaseMode::PreserveMerges
        {
            self.verify_rebased_graph(
                worktree,
                &owner.commits,
                &owner.head,
                &rebase.fork,
                &rebase.onto,
                tip,
                &cancel,
            )
            .is_ok()
        } else {
            let base = owner
                .rebase
                .as_ref()
                .map_or(&owner.head, |rebase| &rebase.onto);
            let range = format!("{}..{}", base.as_str(), tip.as_str());
            let chain = self.read(
                &worktree.root,
                "verify replay ancestry",
                &["rev-list", "--first-parent", "--parents", &range, "--"],
                &cancel,
            );
            chain.is_ok_and(|records| {
                let rows: Vec<_> = records
                    .split(|byte| *byte == b'\n')
                    .filter(|row| !row.is_empty())
                    .collect();
                let expected_count = owner.commits.len()
                    - owner
                        .history
                        .as_ref()
                        .map_or(0, |basis| basis.squash.len().saturating_sub(1));
                (if owner.history.is_some() {
                    rows.len() == expected_count
                } else {
                    rows.len() <= expected_count
                }) && if let Some(last) = rows.last() {
                    rows.iter()
                        .all(|row| row.split(|byte| *byte == b' ').count() == 2)
                        && last.split(|byte| *byte == b' ').nth(1) == Some(base.as_str().as_bytes())
                } else {
                    tip == base
                }
            })
        };
        if !verified {
            return LocalOutcome::Inspect("Git did not report the expected first-parent history. Inspect the branch before retrying.".into());
        }
        if !aborted && owner.history.is_some() {
            let trees =
                self.commit_shape(worktree, &owner.head, &cancel)
                    .and_then(|(before, _)| {
                        self.commit_shape(worktree, tip, &cancel)
                            .map(|(after, _)| (before, after))
                    });
            if !trees.is_ok_and(|(before, after)| before == after) {
                return LocalOutcome::Inspect("Git completed the history edit with a different tree. Inspect the resolved changes. The original tip is retained under refs/desktop-native/history/.".into());
            }
        }
        if let Some(position) = &owner.return_to
            && let Err(message) = self.return_from_replay(worktree, position, tip, &cancel)
        {
            return LocalOutcome::Inspect(message);
        }
        match remove_owner(worktree, owner) {
            Ok(()) => LocalOutcome::Applied(format!(
                "{} {}.",
                owner.label(),
                if aborted { "aborted" } else { "completed" }
            )),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }

    fn replay_command(
        &self,
        worktree: &Worktree,
        command: &[&str],
        cancel: &CancelToken,
    ) -> Result<()> {
        self.replay_command_with_todo(worktree, command, None, cancel)
    }

    fn replay_command_with_todo(
        &self,
        worktree: &Worktree,
        command: &[&str],
        todo: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut args = arguments(&[
            "-c",
            "rerere.enabled=false",
            "-c",
            "submodule.recurse=false",
        ]);
        args.extend(arguments(command));
        let mut environment = vec![("GIT_EDITOR", ":")];
        if let Some(todo) = todo {
            environment.extend([
                (
                    "GIT_SEQUENCE_EDITOR",
                    "printf '%s' \"$DESKTOP_NATIVE_TODO\" >",
                ),
                ("DESKTOP_NATIVE_TODO", todo),
            ]);
        } else {
            environment.push(("GIT_SEQUENCE_EDITOR", ":"));
        }
        self.local_command_with_identity(&worktree.root, &args, None, None, &environment, cancel)
            .and_then(checked)
            .map(|_| ())
    }

    fn replay_paths(
        &self,
        worktree: &Worktree,
        review: &ReplayReview,
        cancel: &CancelToken,
    ) -> Result<HashSet<GitPath>> {
        let mut affected = HashSet::new();
        if let Some(rebase) = &review.rebase {
            let bytes = self
                .read(
                    &worktree.root,
                    "rebase target paths",
                    &[
                        "diff",
                        "--name-only",
                        "--no-ext-diff",
                        "--no-renames",
                        "-z",
                        rebase.fork.as_str(),
                        rebase.onto.as_str(),
                        "--",
                    ],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if !bytes.is_empty() && !bytes.ends_with(b"\0") {
                return Err("The rebase target path list is incomplete.".into());
            }
            affected.extend(
                bytes
                    .split(|byte| *byte == 0)
                    .filter(|path| !path.is_empty())
                    .map(|path| GitPath::new(path.to_owned())),
            );
        }
        for commit in &review.commits {
            let (_, parents) = self.commit_shape(worktree, commit, cancel)?;
            let Some(parent) = parents.first().filter(|_| {
                parents.len() == 1
                    || review
                        .rebase
                        .as_ref()
                        .is_some_and(|basis| basis.mode == RebaseMode::PreserveMerges)
            }) else {
                return Err("Choose ordinary commits with one parent. Root and merge commits need separate handling.".into());
            };
            let paths = self
                .read(
                    &worktree.root,
                    "read replay paths",
                    &[
                        "diff",
                        "--name-only",
                        "--no-ext-diff",
                        "--no-renames",
                        "-z",
                        parent.as_str(),
                        commit.as_str(),
                        "--",
                    ],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if !paths.is_empty() && !paths.ends_with(b"\0") {
                return Err("The replay path list is incomplete.".into());
            }
            affected.extend(
                paths
                    .split(|byte| *byte == 0)
                    .filter(|path| !path.is_empty())
                    .map(|path| GitPath::new(path.to_owned())),
            );
        }
        Ok(affected)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn verify_rebased_graph(
        &self,
        worktree: &Worktree,
        originals: &[ObjectId],
        original_tip: &ObjectId,
        fork: &ObjectId,
        onto: &ObjectId,
        tip: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut mapped = std::collections::HashMap::from([(fork.clone(), onto.clone())]);
        let mut rewritten = HashSet::from([onto.clone()]);
        let mut pending = vec![(original_tip.clone(), tip.clone())];
        while let Some((old, new)) = pending.pop() {
            if let Some(previous) = mapped.get(&old) {
                if *previous == new {
                    continue;
                }
                return Err("The rebased graph changed a reviewed parent relationship.".into());
            }
            if !originals.contains(&old) || !rewritten.insert(new.clone()) {
                return Err("The rebased graph includes an unexpected commit.".into());
            }
            let (_, old_parents) = self.commit_shape(worktree, &old, cancel)?;
            let (_, new_parents) = self.commit_shape(worktree, &new, cancel)?;
            if old_parents.len() != new_parents.len() {
                return Err("The rebased graph changed the number of merge parents.".into());
            }
            pending.extend(old_parents.into_iter().zip(new_parents));
            mapped.insert(old, new);
        }
        if mapped.len() != originals.len() + 1 {
            return Err("Git did not retain all reviewed commits.".into());
        }
        Ok(())
    }

    fn verify_merge_todo(
        &self,
        worktree: &Worktree,
        owner: &ReplayReview,
        basis: &RebaseBasis,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mismatch =
            || "The merge-preserving todo no longer matches the reviewed graph.".to_owned();
        let mut current = &basis.fork;
        let mut labels = std::collections::HashMap::new();
        for path in ["rebase-merge/done", "rebase-merge/git-rebase-todo"] {
            let bytes =
                read_limited(&worktree.git_dir.join(path), 64 * 1024)?.ok_or_else(mismatch)?;
            let text = std::str::from_utf8(&bytes).map_err(|_| mismatch())?;
            for line in text.lines() {
                let mut words = line.split_ascii_whitespace();
                let merged = match words.next() {
                    None => continue,
                    Some(word) if word.starts_with('#') => continue,
                    Some("label" | "l") => {
                        let name = words.next().ok_or_else(mismatch)?.to_owned();
                        if labels.insert(name, current).is_some() {
                            return Err(mismatch());
                        }
                        continue;
                    }
                    Some("reset" | "t") => {
                        current = labels
                            .get(words.next().ok_or_else(mismatch)?)
                            .copied()
                            .ok_or_else(mismatch)?;
                        continue;
                    }
                    Some("pick" | "p") => false,
                    Some("merge" | "m") if words.next() == Some("-C") => true,
                    _ => return Err(mismatch()),
                };
                let hash = words.next().ok_or_else(mismatch)?;
                let mut ids = owner
                    .commits
                    .iter()
                    .filter(|id| id.as_str().starts_with(hash));
                let next = ids.next().ok_or_else(mismatch)?;
                if ids.next().is_some() {
                    return Err(mismatch());
                }
                let (_, parents) = self.commit_shape(worktree, next, cancel)?;
                let mut replayed = vec![current];
                if merged {
                    for name in words.take_while(|word| !word.starts_with('#')) {
                        replayed.push(labels.get(name).copied().ok_or_else(mismatch)?);
                    }
                    if replayed.len() < 2 {
                        return Err(mismatch());
                    }
                }
                if !parents.iter().eq(replayed) {
                    return Err(mismatch());
                }
                current = next;
            }
        }
        if current != &owner.head {
            return Err(mismatch());
        }
        Ok(())
    }

    pub(super) fn reject_ignored_overlap(
        &self,
        worktree: &Worktree,
        affected: &HashSet<GitPath>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let bytes = self
            .read(
                &worktree.root,
                "inspect ignored paths",
                &[
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "-z",
                    "--",
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !bytes.is_empty() && !bytes.ends_with(b"\0") {
            return Err("The ignored path list is incomplete.".into());
        }
        let key = |path: &[u8]| {
            if cfg!(windows) {
                String::from_utf8_lossy(path).to_lowercase().into_bytes()
            } else {
                path.to_vec()
            }
        };
        fn prefixes(path: &[u8]) -> impl Iterator<Item = &[u8]> {
            path.iter()
                .enumerate()
                .filter_map(move |(index, byte)| (*byte == b'/').then_some(&path[..index]))
        }
        let files: HashSet<_> = affected.iter().map(|path| key(path.bytes())).collect();
        let directories: HashSet<_> = files.iter().flat_map(|path| prefixes(path)).collect();
        for path in bytes
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            let path = key(path);
            if files.contains(&path)
                || directories.contains(path.as_slice())
                || prefixes(&path).any(|prefix| files.contains(prefix))
            {
                return Err("An ignored file overlaps the selected commit paths. Move it aside before replaying.".into());
            }
        }
        Ok(())
    }
}
