use super::{
    RECOVERY_MARKER, Result, arguments, checked, commit, external_operation, marker_exists,
    read_limited,
};
use crate::Git;
use desktop_core::{
    CancelToken, ChangeKind, GitPath, LocalOutcome, ObjectFormat, ObjectId, RecoveryReview,
    StagedBasis, Status, Worktree,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

struct Record {
    action: &'static str,
    branch: String,
    old_tip: Option<ObjectId>,
    proposed: Option<ObjectId>,
    lock_token: Option<String>,
    preserved: Option<(StagedBasis, StagedBasis)>,
    assisted: Option<(StagedBasis, Option<StagedBasis>)>,
}

impl Record {
    fn parse(bytes: &[u8], format: ObjectFormat) -> Result<Self> {
        let invalid = || {
            "The native recovery record is invalid. Inspect the repository in Git before changing it.".to_owned()
        };
        let mut lines = std::str::from_utf8(bytes).map_err(|_| invalid())?.lines();
        let version = match lines.next() {
            Some("version=1") => 1,
            Some("version=2") => 2,
            Some("version=3") => 3,
            Some("version=4") => 4,
            _ => return Err(invalid()),
        };
        let action = match lines.next() {
            Some("action=commit") if version < 4 => "Commit",
            Some("action=assisted") if matches!(version, 2 | 4) => "Assisted commits",
            Some("action=undo") if version < 4 => "Undo",
            Some("action=reset") if matches!(version, 2 | 3) => "Reset",
            Some("action=discard") if version == 3 => "Discard",
            _ => return Err(invalid()),
        };
        let branch = lines
            .next()
            .and_then(|line| line.strip_prefix("branch="))
            .ok_or_else(invalid)?;
        let branch = if matches!(action, "Undo" | "Reset") {
            branch.strip_prefix("refs/heads/").ok_or_else(invalid)?
        } else {
            branch
        };
        let mut object = |key| {
            let value = lines
                .next()
                .and_then(|line| line.strip_prefix(key))
                .ok_or_else(invalid)?;
            if value == "unborn" {
                return Ok(None);
            }
            ObjectId::parse(value.as_bytes(), format)
                .map(Some)
                .ok_or_else(invalid)
        };
        let old_tip = object("old=")?;
        let proposed = object("proposed=")?;
        let lock_token = if version >= 2 {
            let token = lines
                .next()
                .and_then(|line| line.strip_prefix("index-lock="))
                .ok_or_else(invalid)?;
            if !token
                .strip_prefix("desktop-native-index-")
                .is_some_and(|suffix| {
                    suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
            {
                return Err(invalid());
            }
            Some(token.to_owned())
        } else {
            None
        };
        let (preserved, assisted) = if matches!(version, 3 | 4) {
            let before = lines
                .next()
                .and_then(|line| line.strip_prefix("index-before="))
                .and_then(decode_digest)
                .ok_or_else(invalid)?;
            let after = lines
                .next()
                .and_then(|line| line.strip_prefix("index-after="))
                .ok_or_else(invalid)?;
            if version == 4 {
                let after = if after == "unpublished" {
                    None
                } else {
                    Some(decode_digest(after).ok_or_else(invalid)?)
                };
                (None, Some((before, after)))
            } else {
                (
                    Some((before, decode_digest(after).ok_or_else(invalid)?)),
                    None,
                )
            }
        } else {
            (None, None)
        };
        if (branch.is_empty() && action != "Discard")
            || branch.chars().any(char::is_control)
            || lines.next().is_some()
            || (action == "Undo" && old_tip.is_none())
            || (action == "Undo" && preserved.is_some())
            || (action == "Reset"
                && (old_tip.is_none() || proposed.is_none() || preserved.is_some()))
            || (action == "Commit" && proposed.is_none())
            || (action == "Assisted commits" && (old_tip.is_none() || proposed.is_none()))
            || (action == "Discard" && proposed != old_tip)
        {
            return Err(invalid());
        }
        Ok(Self {
            action,
            branch: branch.into(),
            old_tip,
            proposed,
            lock_token,
            preserved,
            assisted,
        })
    }
}

fn decode_digest(value: &str) -> Option<StagedBasis> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut digest = [0; 32];
    for (index, byte) in digest.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(StagedBasis(digest))
}

fn encode_digest(value: &StagedBasis) -> String {
    value.0.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(super) struct AssistedJournal {
    pub directory: PathBuf,
    path: PathBuf,
    header: String,
    token: String,
    before: String,
    bytes: Vec<u8>,
}

impl AssistedJournal {
    pub fn start(
        worktree: &Worktree,
        branch: &str,
        base: &ObjectId,
        token: &str,
        before: &StagedBasis,
    ) -> Result<Self> {
        let path = worktree.git_dir.join(RECOVERY_MARKER);
        let mut journal = Self {
            directory: assisted_directory(worktree, token),
            path,
            header: format!(
                "version=4\naction=assisted\nbranch={branch}\nold={}\n",
                base.as_str()
            ),
            token: token.into(),
            before: encode_digest(before),
            bytes: Vec::new(),
        };
        if journal.directory.symlink_metadata().is_ok() {
            return Err("The private assisted commit directory already exists.".into());
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&journal.path)
            .map_err(|_| "A recovery record already exists or cannot be created.")?;
        journal.bytes = journal.encode(base, None);
        file.write_all(&journal.bytes)
            .and_then(|()| file.sync_all())
            .map_err(|_| "Could not save the assisted recovery record.")?;
        fs::create_dir(&journal.directory)
            .map_err(|_| "Could not create the private assisted commit directory.")?;
        let mut owner = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(journal.directory.join("owner"))
            .map_err(|_| "Could not identify the private assisted commit directory.")?;
        owner
            .write_all(journal.token.as_bytes())
            .and_then(|()| owner.sync_all())
            .map_err(|_| "Could not save the assisted commit directory owner.")?;
        Ok(journal)
    }

    fn encode(&self, tip: &ObjectId, after: Option<&StagedBasis>) -> Vec<u8> {
        let after = after.map_or_else(|| "unpublished".into(), encode_digest);
        format!(
            "{}proposed={}\nindex-lock={}\nindex-before={}\nindex-after={after}\n",
            self.header,
            tip.as_str(),
            self.token,
            self.before
        )
        .into_bytes()
    }

    pub fn unchanged(&self) -> bool {
        read_limited(&self.path, 8192).ok().flatten().as_ref() == Some(&self.bytes)
    }

    pub fn owns_directory(&self) -> bool {
        verified_assisted_directory(&self.directory).unwrap_or(false)
            && read_limited(&self.directory.join("owner"), 256)
                .ok()
                .flatten()
                .as_deref()
                == Some(self.token.as_bytes())
    }

    pub fn record_tip(&mut self, tip: &ObjectId, after: Option<&StagedBasis>) -> Result<()> {
        if !self.owns_directory() || !self.unchanged() {
            return Err("The assisted recovery record or private directory changed.".into());
        }
        let bytes = self.encode(tip, after);
        let mut file = tempfile::NamedTempFile::new_in(&self.directory)
            .map_err(|_| "Could not prepare the next assisted recovery record.")?;
        file.write_all(&bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| "Could not save the next assisted recovery record.")?;
        if !self.unchanged() {
            return Err("The assisted recovery record changed.".into());
        }
        file.persist(&self.path)
            .map_err(|_| "Could not install the next assisted recovery record.")?;
        self.bytes = bytes;
        Ok(())
    }
}

fn assisted_directory(worktree: &Worktree, token: &str) -> PathBuf {
    worktree
        .git_dir
        .join(format!("desktop-native-assisted-{token}"))
}

fn remove_assisted_directory(worktree: &Worktree, record: &Record) -> Result<()> {
    let token = record
        .lock_token
        .as_deref()
        .ok_or("Missing assisted recovery lock identifier.")?;
    let path = assisted_directory(worktree, token);
    if !verified_assisted_directory(&path)? {
        return Ok(());
    }
    let owner = path.join("owner");
    let cleanup_error = |_| "Could not remove the private assisted commit files.";
    match read_limited(&owner, 256)? {
        None => {
            // An interruption before writing ownership or after removing it can only leave an empty folder.
            return fs::remove_dir(&path).map_err(|_| {
                "The private assisted directory has no matching owner and was preserved.".into()
            });
        }
        Some(bytes) if bytes == token.as_bytes() => {}
        Some(_) => {
            return Err(
                "The private assisted directory has a different owner and was preserved.".into(),
            );
        }
    }
    for entry in fs::read_dir(&path).map_err(cleanup_error)? {
        let entry = entry.map_err(cleanup_error)?;
        if entry.file_name() == "owner" {
            continue;
        }
        let kind = entry.file_type().map_err(cleanup_error)?;
        if kind.is_dir() {
            fs::remove_dir_all(entry.path()).map_err(cleanup_error)?;
        } else {
            fs::remove_file(entry.path()).map_err(cleanup_error)?;
        }
    }
    fs::remove_file(owner).map_err(cleanup_error)?;
    fs::remove_dir(path)
        .map_err(|_| "Could not remove the empty private assisted directory.".into())
}

fn verified_assisted_directory(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Ok(metadata) if metadata.is_dir() => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if metadata.file_attributes() & 0x400 != 0 {
                    return Err(
                        "The private assisted commit directory was replaced by a reparse point."
                            .into(),
                    );
                }
            }
            Ok(true)
        }
        _ => {
            Err("The private assisted commit directory changed. Inspect it before cleanup.".into())
        }
    }
}

enum IndexAfterHook {
    Keep,
    /// The folder of a private index that matches the new tip.
    Replace(tempfile::TempDir),
    /// Something else was staged since.
    Foreign,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AssistedState {
    Cleanup,
    Rollback,
    Diverged,
}

impl Record {
    fn assisted_state(&self, worktree: &Worktree, status: &Status) -> Result<AssistedState> {
        let Some((before, after)) = &self.assisted else {
            return Ok(AssistedState::Diverged);
        };
        if status.branch.as_deref() != Some(self.branch.as_str())
            || external_operation(worktree).is_some()
            || super::recursive_pull::pending(worktree)
        {
            return Ok(AssistedState::Diverged);
        }
        let index =
            commit::index_digest(commit::read_index(&worktree.git_dir.join("index"))?.as_deref());
        Ok(
            if status.head == self.old_tip && &index == before
                || status.head == self.proposed && after.as_ref() == Some(&index)
            {
                AssistedState::Cleanup
            } else if status.head == self.proposed && &index == before {
                AssistedState::Rollback
            } else {
                AssistedState::Diverged
            },
        )
    }
}

impl Git {
    pub fn has_assisted_recovery(&self, worktree: &Worktree) -> bool {
        self.read_recovery_record(worktree)
            .ok()
            .is_some_and(|bytes| bytes.starts_with(b"version=4\naction=assisted\n"))
    }

    // Called with the worktree writer held. Recovery on inspection never moves a ref or writes the index.
    pub fn reconcile_assisted_cleanup(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<()> {
        let bytes = self.read_recovery_record(worktree)?;
        self.finish_assisted_cleanup(worktree, &bytes, None, cancel)
    }

    fn finish_assisted_cleanup(
        &self,
        worktree: &Worktree,
        reviewed: &[u8],
        expected: Option<&Status>,
        cancel: &CancelToken,
    ) -> Result<()> {
        let record = Record::parse(reviewed, worktree.object_format)?;
        if record.assisted.is_none() {
            return Err("The recovery record does not belong to an assisted commit run.".into());
        }
        let token = record
            .lock_token
            .as_deref()
            .ok_or("Missing assisted recovery lock identifier.")?;
        let index = worktree.git_dir.join("index");
        let lock = index.with_extension("lock");
        let original = commit::read_index(&index)?;
        // An active assisted run holds the OS lock. An external Git lock has different bytes.
        let stale = if marker_exists(worktree, "index.lock") {
            Some(open_owned_lock(&lock, token)?)
        } else {
            None
        };
        let reservation = if stale.is_none() {
            Some(commit::IndexLock::acquire_with_token(
                &index,
                &original,
                token.into(),
            )?)
        } else {
            None
        };
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if cancel.is_cancelled()
            || expected.is_some_and(|expected| expected != &status)
            || self.read_recovery_record(worktree)? != reviewed
            || record.assisted_state(worktree, &status)? != AssistedState::Cleanup
        {
            return Err(
                "The assisted batch still needs recovery. Review its recorded branch and index."
                    .into(),
            );
        }
        remove_assisted_directory(worktree, &record)?;
        if stale.is_some() {
            fs::remove_file(&lock)
                .map_err(|_| "Could not remove the inactive assisted index reservation.")?;
        }
        drop(stale);
        drop(reservation);
        if marker_exists(worktree, "index.lock") || self.read_recovery_record(worktree)? != reviewed
        {
            return Err("The index reservation or recovery record still needs review.".into());
        }
        fs::remove_file(worktree.git_dir.join(RECOVERY_MARKER))
            .map_err(|_| "Could not clear the assisted recovery record.".into())
    }

    pub(super) fn rollback_assisted_recovery(
        &self,
        worktree: &Worktree,
        expected: &Status,
        reviewed: &[u8],
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let record = Record::parse(reviewed, worktree.object_format)?;
        let token = record
            .lock_token
            .as_deref()
            .ok_or("Missing assisted recovery lock identifier.")?;
        let path = worktree.git_dir.join("index");
        let bytes = commit::read_index(&path)?;
        let guard = commit::IndexLock::acquire_with_token(&path, &bytes, token.into())?;
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if &status != expected
            || cancel.is_cancelled()
            || self.read_recovery_record(worktree)? != reviewed
            || record.assisted_state(worktree, &status)? != AssistedState::Rollback
        {
            return Err(
                "Git state changed or the assisted commits cannot be rolled back safely.".into(),
            );
        }
        let old = record
            .old_tip
            .as_ref()
            .ok_or("The original assisted commit is unavailable.")?;
        let tip = record
            .proposed
            .as_ref()
            .ok_or("The interrupted assisted commit is unavailable.")?;
        let updated = self
            .local_command(
                &worktree.root,
                &arguments(&[
                    "update-ref",
                    "-m",
                    "desktop: rollback interrupted assisted commits",
                    &format!("refs/heads/{}", record.branch),
                    old.as_str(),
                    tip.as_str(),
                ]),
                None,
                None,
                &CancelToken::default(),
            )
            .and_then(checked);
        drop(guard);
        if let Err(error) = updated {
            return Ok(LocalOutcome::Inspect(format!(
                "The interrupted rollback needs inspection. {error}"
            )));
        }
        match self.finish_assisted_cleanup(worktree, reviewed, None, &CancelToken::default()) {
            Ok(()) => Ok(LocalOutcome::Applied("Rolled back the interrupted assisted commits. Your working files and index were preserved.".into())),
            Err(error) => Ok(LocalOutcome::Inspect(format!("The assisted commits were rolled back. {error}"))),
        }
    }

    pub fn recovery_review(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<RecoveryReview> {
        let record = self.read_recovery_record(worktree)?;
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        self.review_record(worktree, record, &status, false, cancel)
    }

    fn read_recovery_record(&self, worktree: &Worktree) -> Result<Vec<u8>> {
        read_limited(&worktree.git_dir.join(RECOVERY_MARKER), 8192)?
            .ok_or_else(|| "There is no pending native recovery record.".into())
    }

    fn review_record(
        &self,
        worktree: &Worktree,
        bytes: Vec<u8>,
        status: &Status,
        own_index_lock: bool,
        cancel: &CancelToken,
    ) -> Result<RecoveryReview> {
        let record = Record::parse(&bytes, worktree.object_format)?;
        let assisted = record
            .assisted
            .as_ref()
            .map(|_| record.assisted_state(worktree, status))
            .transpose()?;
        let mut hooked = None;
        let tip_matches = if let Some(state) = assisted {
            state != AssistedState::Diverged
        } else if status.head == record.old_tip {
            true
        } else if matches!(record.action, "Undo" | "Reset") {
            status.head == record.proposed
        } else if matches!(record.action, "Discard" | "Assisted commits") {
            false
        } else if let Some(head) = &status.head {
            let (tree, parents) = self.commit_shape(worktree, head, cancel)?;
            let expected_parents: Vec<_> = record.old_tip.iter().cloned().collect();
            let follows = parents == expected_parents
                || if let Some(old) = &record.old_tip
                    && record.preserved.is_none()
                {
                    parents == self.commit_shape(worktree, old, cancel)?.1
                } else {
                    false
                };
            // The commit took the place it was meant for with other contents, as a commit
            // hook leaves it.
            if follows && Some(&tree) != record.proposed.as_ref() {
                hooked = Some(tree);
            }
            follows
        } else {
            false
        };
        let blocking_reason = if !own_index_lock && marker_exists(worktree, "index.lock") {
            Some(
                "Git still has an index lock. Resolve ownership of that lock before acknowledging recovery.",
            )
        } else if external_operation(worktree).is_some() {
            Some("Finish the other Git operation before acknowledging recovery.")
        } else if status.branch.as_deref().unwrap_or("") != record.branch.as_str() || !tip_matches {
            Some(
                "The current branch or tip differs from the recorded transition. Inspect Git history before acknowledging recovery.",
            )
        } else if let Some(state) = assisted {
            (state == AssistedState::Rollback).then_some(
                "The branch has verified interrupted assisted commits. Review and roll them back to restore the original branch.",
            )
        } else if let Some(tree) = &hooked {
            let conflicted = status
                .changes
                .iter()
                .any(|change| change.kind == ChangeKind::Conflicted);
            let bytes = commit::read_index(&worktree.git_dir.join("index"))?;
            (conflicted
                || matches!(
                    self.index_after_hook(worktree, &record, tree, &bytes, cancel)?,
                    IndexAfterHook::Foreign
                ))
            .then_some(
                "The index holds staged changes made after the commit. Review and reconcile them in Git first.",
            )
        } else if let Some((before, after)) = &record.preserved {
            let observed = self.staged_basis(worktree, None, cancel)?;
            let matches = if record.action == "Discard" {
                observed == *before || observed == *after
            } else if status.head == record.old_tip {
                observed == *before
            } else {
                observed == *after
            };
            (!matches).then_some(
                "The Git index differs from the recorded staged contents. Review and reconcile it in Git first.",
            )
        } else if status.changes.iter().any(|change| {
            change.kind == ChangeKind::Conflicted
                || (change.kind != ChangeKind::Untracked && change.index != b'.')
        }) {
            Some(
                "The index still contains staged changes or conflicts. Review and reconcile them in Git first.",
            )
        } else {
            None
        };
        let can_release_lock = !own_index_lock
            && record.lock_token.as_ref().is_some_and(|token| {
                open_owned_lock(&worktree.git_dir.join("index.lock"), token).is_ok()
            });
        let hook_changes = match (&hooked, &record.proposed) {
            (Some(tree), Some(proposed)) => {
                self.tree_changes(worktree, Some(proposed), tree, cancel)?
            }
            _ => Vec::<GitPath>::new(),
        };
        Ok(RecoveryReview {
            hook_changes,
            record: bytes,
            action: record.action,
            branch: if record.branch.is_empty() {
                "Detached HEAD".into()
            } else {
                record.branch
            },
            old_tip: record.old_tip,
            current_tip: status.head.clone(),
            blocking_reason: blocking_reason.map(str::to_owned),
            can_release_lock,
            can_rollback_assisted: assisted == Some(AssistedState::Rollback)
                && !own_index_lock
                && !marker_exists(worktree, "index.lock"),
        })
    }

    /// What the index needs once a commit changed by its hook is accepted. The app left the
    /// index of the earlier tip in place, which would show the whole commit as undone.
    fn index_after_hook(
        &self,
        worktree: &Worktree,
        record: &Record,
        tree: &ObjectId,
        index: &Option<Vec<u8>>,
        cancel: &CancelToken,
    ) -> Result<IndexAfterHook> {
        if let Some((before, after)) = &record.preserved {
            let observed = self.staged_basis(worktree, None, cancel)?;
            return Ok(if observed == *before || observed == *after {
                IndexAfterHook::Keep
            } else {
                IndexAfterHook::Foreign
            });
        }
        let temp = tempfile::tempdir_in(&worktree.git_dir)
            .map_err(|_| "Could not prepare a private index.")?;
        let private = temp.path().join("index");
        let run = |args: &[&str]| {
            self.local_command(
                &worktree.root,
                &arguments(args),
                Some(&private),
                None,
                cancel,
            )
            .and_then(checked)
        };
        match index {
            Some(bytes) => {
                fs::write(&private, bytes).map_err(|_| "Could not copy the index.")?;
            }
            None => {
                run(&["read-tree", "--empty"])?;
            }
        }
        let current = self.index_tree(worktree, &private, cancel)?;
        if &current == tree {
            return Ok(IndexAfterHook::Keep);
        }
        let before = match &record.old_tip {
            Some(old) => self.commit_shape(worktree, old, cancel)?.0 == current,
            None => self
                .index_entries(worktree, Some(&private), cancel)?
                .is_empty(),
        };
        if !before && Some(&current) != record.proposed.as_ref() {
            return Ok(IndexAfterHook::Foreign);
        }
        run(&["read-tree", "-i", "-m", tree.as_str()])?;
        Ok(IndexAfterHook::Replace(temp))
    }

    pub(super) fn clear_recovery(
        &self,
        worktree: &Worktree,
        expected: &Status,
        record: &[u8],
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        if self.has_assisted_recovery(worktree) {
            self.finish_assisted_cleanup(worktree, record, Some(expected), cancel)?;
            return Ok(LocalOutcome::Applied("Cleared the assisted recovery files. Git history, the index and working files stayed in place.".into()));
        }
        let index = worktree.git_dir.join("index");
        let bytes = commit::read_index(&index)?;
        let reservation = commit::IndexLock::acquire(&index, &bytes)?;
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let current_record = self.read_recovery_record(worktree)?;
        if current_record != record || &status != expected || cancel.is_cancelled() {
            return Err("Git state or the recovery record changed after review. Refresh and inspect it again.".into());
        }
        let review = self.review_record(worktree, current_record, &status, true, cancel)?;
        if let Some(reason) = review.blocking_reason {
            return Err(reason);
        }
        self.expect_head(&worktree.root, status.head.as_ref(), cancel)
            .map_err(|error| error.to_string())?;
        if self.read_recovery_record(worktree)? != record {
            return Err("The native recovery record changed again.".into());
        }
        if !review.hook_changes.is_empty()
            && let Some(head) = &status.head
        {
            let parsed = Record::parse(record, worktree.object_format)?;
            let (tree, _) = self.commit_shape(worktree, head, cancel)?;
            match self.index_after_hook(worktree, &parsed, &tree, &bytes, cancel)? {
                IndexAfterHook::Keep => {}
                IndexAfterHook::Replace(temp) => {
                    reservation.publish(&index, &bytes, &temp.path().join("index"))?;
                }
                IndexAfterHook::Foreign => {
                    return Err(
                        "The index changed after review. Refresh and inspect it again.".into(),
                    );
                }
            }
            fs::remove_file(worktree.git_dir.join(RECOVERY_MARKER))
                .map_err(|_| "Could not clear the reviewed native recovery record.")?;
            return Ok(LocalOutcome::Applied(
                "Kept the commit as its hook left it. Working files stayed in place.".into(),
            ));
        }
        fs::remove_file(worktree.git_dir.join(RECOVERY_MARKER))
            .map_err(|_| "Could not clear the reviewed native recovery record.")?;
        Ok(LocalOutcome::Applied("Cleared the resolved recovery record. Git history, the index and working files stayed in place.".into()))
    }

    pub(super) fn release_recovery_lock(
        &self,
        worktree: &Worktree,
        expected: &Status,
        reviewed: &[u8],
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let bytes = self.read_recovery_record(worktree)?;
        if bytes != reviewed {
            return Err("The recovery record changed after review.".into());
        }
        let record = Record::parse(&bytes, worktree.object_format)?;
        let token = record
            .lock_token
            .ok_or("This recovery record cannot identify an app-owned lock.")?;
        let path = worktree.git_dir.join("index.lock");
        let reservation = open_owned_lock(&path, &token)?;
        if cancel.is_cancelled()
            || &self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?
                != expected
            || self.read_recovery_record(worktree)? != bytes
        {
            return Err(
                "Git state changed after recovery review. The index lock was preserved.".into(),
            );
        }
        fs::remove_file(&path).map_err(|_| "The app-owned reservation could not be released.")?;
        drop(reservation);
        Ok(LocalOutcome::Applied("Released the app-owned index reservation. Review the staged state before clearing the recovery record.".into()))
    }
}

fn open_owned_lock(path: &Path, token: &str) -> Result<File> {
    if !path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == token.len() as u64)
    {
        return Err(
            "The existing index lock is unavailable or belongs to another operation.".into(),
        );
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(|_| "Could not open the app-owned index reservation.")?;
    file.try_lock()
        .map_err(|_| "The index reservation is still in use.")?;
    let mut contents = Vec::new();
    (&mut file)
        .take(256)
        .read_to_end(&mut contents)
        .map_err(|_| "Could not read the index reservation.")?;
    if contents != token.as_bytes() {
        return Err("The existing index lock does not belong to this recovery record.".into());
    }
    Ok(file)
}
