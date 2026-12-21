use super::{
    Git, Result,
    merge::{MERGE_OWNER, SQUASH_PROOF},
    replay,
};
use super::{RECOVERY_MARKER, object, read_limited};
use desktop_core::{
    CancelToken, ChangeKind, LocalOutcome, NativeOperationRecords, ObjectId, OperationDetails,
    OperationKind, OperationPhase, Status, Worktree,
};
use std::{fs, io::ErrorKind};

pub(super) fn operation(worktree: &Worktree) -> Option<OperationKind> {
    if marker_exists(worktree, RECOVERY_MARKER) {
        return Some(OperationKind::IndexRecovery);
    }
    external_operation(worktree)
}

pub(super) fn external_operation(worktree: &Worktree) -> Option<OperationKind> {
    use OperationKind::*;
    match rebase_directory(worktree) {
        RebaseDirectory::Merge => return Some(Rebase),
        RebaseDirectory::Apply => {
            return Some(if marker_exists(worktree, "rebase-apply/applying") {
                ApplyMailbox
            } else {
                Rebase
            });
        }
        RebaseDirectory::Ambiguous => return Some(Unidentified),
        RebaseDirectory::Absent => {}
    }
    let mut found = [
        ("MERGE_HEAD", Merge),
        ("CHERRY_PICK_HEAD", CherryPick),
        ("REVERT_HEAD", Revert),
        ("BISECT_START", Bisect),
    ]
    .into_iter()
    .filter_map(|(name, kind)| marker_exists(worktree, name).then_some(kind));
    match (found.next(), found.next()) {
        (Some(_), Some(_)) => Some(Unidentified),
        (Some(kind), None) => Some(kind),
        _ if marker_exists(worktree, "sequencer") => {
            let todo = read_limited(&worktree.git_dir.join("sequencer/todo"), 64 * 1024)
                .ok()
                .flatten();
            let commands: Vec<_> = todo
                .as_deref()
                .and_then(|todo| std::str::from_utf8(todo).ok())
                .map(|todo| {
                    todo.lines()
                        .filter_map(|line| {
                            let line = line.trim_start();
                            if line.starts_with('#') {
                                None
                            } else {
                                line.split_ascii_whitespace().next()
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(match commands.first().copied() {
                Some("pick") if commands.iter().all(|command| *command == "pick") => CherryPick,
                Some("revert") if commands.iter().all(|command| *command == "revert") => Revert,
                _ => Sequence,
            })
        }
        _ if marker_exists(worktree, "SQUASH_MSG") => Some(SquashMerge),
        _ => None,
    }
}

pub(crate) fn inspect_operation(worktree: &Worktree, status: &Status) -> Option<OperationDetails> {
    use OperationKind::*;
    let conflicts = status
        .changes
        .iter()
        .filter(|change| change.kind == ChangeKind::Conflicted)
        .count();
    let kind = operation(worktree).or((conflicts > 0).then_some(Unidentified))?;
    let directory = match rebase_directory(worktree) {
        RebaseDirectory::Merge => Some(("rebase-merge", "msgnum", "end")),
        RebaseDirectory::Apply => Some(("rebase-apply", "next", "last")),
        _ => None,
    };
    let progress = directory.and_then(|(directory, next, last)| {
        let current = read_number(worktree, &format!("{directory}/{next}"))?;
        let total = read_number(worktree, &format!("{directory}/{last}"))?;
        (current > 0 && current <= total).then_some((current, total))
    });
    let original_head = if let Some((directory, ..)) = directory {
        read_id(worktree, &format!("{directory}/orig-head"))
    } else {
        match kind {
            Merge | SquashMerge => read_id(worktree, "ORIG_HEAD"),
            CherryPick | Revert | Sequence => read_id(worktree, "sequencer/head"),
            _ => None,
        }
    };
    let onto =
        directory.and_then(|(directory, ..)| read_id(worktree, &format!("{directory}/onto")));
    let commits = match kind {
        Merge => read_ids(worktree, "MERGE_HEAD").unwrap_or_default(),
        Rebase => read_id(worktree, "REBASE_HEAD").into_iter().collect(),
        CherryPick => read_id(worktree, "CHERRY_PICK_HEAD").into_iter().collect(),
        Revert => read_id(worktree, "REVERT_HEAD").into_iter().collect(),
        _ => Vec::new(),
    };
    let phase = match kind {
        IndexRecovery | SquashMerge | Unidentified | Sequence => OperationPhase::Uncertain,
        Merge if commits.is_empty() => OperationPhase::Uncertain,
        Rebase if original_head.is_none() || onto.is_none() || progress.is_none() => {
            OperationPhase::Uncertain
        }
        _ if conflicts > 0 => OperationPhase::Conflicts,
        Bisect => OperationPhase::InProgress,
        _ => OperationPhase::AwaitingContinuation,
    };
    let mut details = OperationDetails {
        kind,
        phase,
        conflicts,
        original_head,
        onto,
        commits,
        progress,
        native_actions: false,
        abort_available: false,
        skip_available: false,
        records: None,
        recursive_pull: None,
    };
    if kind == Merge {
        details.native_actions = details.commits.len() == 1
            && status.branch.is_some()
            && details.original_head.is_some()
            && details.original_head == status.head;
        details.abort_available = super::merge::owns_merge(worktree, status, &details);
    } else if kind == SquashMerge
        && let Some(source) = super::merge::owned_squash_source(worktree, status, &details)
    {
        details.native_actions = true;
        details.abort_available = true;
        details.commits = vec![source];
        details.phase = if conflicts > 0 {
            OperationPhase::Conflicts
        } else {
            OperationPhase::AwaitingContinuation
        };
    } else if matches!(kind, CherryPick | Revert | Rebase)
        && super::replay::owns_replay(worktree, status, &details)
    {
        details.native_actions = true;
        details.abort_available = true;
        details.skip_available = phase == OperationPhase::AwaitingContinuation
            && super::replay::replay_skip_available(worktree, status);
        if matches!(kind, CherryPick | Revert) {
            details.progress = super::replay::replay_progress(worktree, status, &details);
        }
    }
    Some(details)
}

pub(crate) fn inspect_with_records(
    worktree: &Worktree,
    status: &Status,
) -> Option<OperationDetails> {
    inspect_operation(worktree, status).or_else(|| {
        if super::recursive_pull::pending(worktree) {
            return Some(OperationDetails {
                kind: OperationKind::RecursivePull,
                phase: OperationPhase::Uncertain,
                conflicts: 0,
                original_head: None,
                onto: None,
                commits: Vec::new(),
                progress: None,
                native_actions: false,
                abort_available: false,
                skip_available: false,
                records: None,
                recursive_pull: super::recursive_pull::record(worktree).ok().flatten(),
            });
        }
        if ![MERGE_OWNER, SQUASH_PROOF, replay::OWNER]
            .iter()
            .any(|name| marker_exists(worktree, name))
        {
            return None;
        }
        Some(OperationDetails {
            kind: OperationKind::NativeRecord,
            phase: OperationPhase::Uncertain,
            conflicts: 0,
            original_head: None,
            onto: None,
            commits: Vec::new(),
            progress: None,
            native_actions: false,
            abort_available: false,
            skip_available: false,
            records: records(worktree).ok(),
            recursive_pull: None,
        })
    })
}

fn records(worktree: &Worktree) -> Result<NativeOperationRecords> {
    Ok(NativeOperationRecords {
        merge: read_limited(&worktree.git_dir.join(MERGE_OWNER), 4096)?,
        squash: read_limited(&worktree.git_dir.join(SQUASH_PROOF), 32)?,
        replay: read_limited(&worktree.git_dir.join(replay::OWNER), 8192)?,
    })
}

impl Git {
    pub(super) fn acknowledge_operation(
        &self,
        worktree: &Worktree,
        expected: &Status,
        reviewed: &NativeOperationRecords,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        self.expect_local(worktree, expected, cancel)?;
        if marker_exists(worktree, "index.lock") || &records(worktree)? != reviewed {
            return Err(
                "Git state or the operation record changed. Review it again after Git finishes."
                    .into(),
            );
        }
        for (name, bytes, limit) in [
            (SQUASH_PROOF, &reviewed.squash, 32),
            (MERGE_OWNER, &reviewed.merge, 4096),
            (replay::OWNER, &reviewed.replay, 8192),
        ] {
            if bytes.is_none() {
                continue;
            }
            self.expect_local(worktree, expected, cancel)?;
            let path = worktree.git_dir.join(name);
            if marker_exists(worktree, "index.lock") || &read_limited(&path, limit)? != bytes {
                return Err("The operation record changed. Refresh before retrying.".into());
            }
            fs::remove_file(path)
                .map_err(|_| "Could not clear the reviewed native operation record.")?;
        }
        Ok(LocalOutcome::Applied(
            "Cleared the native operation record. Git history and working files were preserved."
                .into(),
        ))
    }
}

enum RebaseDirectory {
    Absent,
    Merge,
    Apply,
    Ambiguous,
}

fn rebase_directory(worktree: &Worktree) -> RebaseDirectory {
    match (
        marker_exists(worktree, "rebase-merge"),
        marker_exists(worktree, "rebase-apply"),
    ) {
        (true, true) => RebaseDirectory::Ambiguous,
        (true, false)
            if worktree
                .git_dir
                .join("rebase-merge")
                .symlink_metadata()
                .is_ok_and(|info| info.is_dir()) =>
        {
            RebaseDirectory::Merge
        }
        (false, true)
            if worktree
                .git_dir
                .join("rebase-apply")
                .symlink_metadata()
                .is_ok_and(|info| info.is_dir()) =>
        {
            RebaseDirectory::Apply
        }
        (false, false) => RebaseDirectory::Absent,
        _ => RebaseDirectory::Ambiguous,
    }
}

pub(super) fn marker_exists(worktree: &Worktree, name: &str) -> bool {
    !matches!(worktree.git_dir.join(name).symlink_metadata(), Err(error) if error.kind() == ErrorKind::NotFound)
}

fn read_number(worktree: &Worktree, name: &str) -> Option<u32> {
    let bytes = read_limited(&worktree.git_dir.join(name), 64).ok()??;
    std::str::from_utf8(&bytes).ok()?.trim().parse().ok()
}

fn read_id(worktree: &Worktree, name: &str) -> Option<ObjectId> {
    let bytes = read_limited(&worktree.git_dir.join(name), 256).ok()??;
    object(&bytes, worktree).ok()
}

fn read_ids(worktree: &Worktree, name: &str) -> Option<Vec<ObjectId>> {
    let bytes = read_limited(&worktree.git_dir.join(name), 32 * 1024).ok()??;
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes.as_slice());
    bytes
        .split(|&byte| byte == b'\n')
        .map(|line| ObjectId::parse(line, worktree.object_format))
        .collect()
}
