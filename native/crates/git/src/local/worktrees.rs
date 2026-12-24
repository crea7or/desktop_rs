use super::{Git, Result, arguments, checked, git_index_argument, operation};
use desktop_core::{CancelToken, ObjectId, Worktree, WorktreeEdit, WorktreeEntry};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
};

impl Git {
    pub fn editable_worktree(
        &self,
        current: &Worktree,
        expected: &WorktreeEntry,
        cancel: &CancelToken,
    ) -> Result<Worktree> {
        if expected.main
            || expected.current
            || expected.locked
            || !expected.available
            || !self.list_worktrees(current, cancel)?.contains(expected)
        {
            return Err(
                "Select an available, unlocked linked worktree other than the open checkout."
                    .into(),
            );
        }
        let linked = self
            .discover(&expected.path, cancel)
            .map_err(|error| error.to_string())?;
        if linked.common_dir != current.common_dir
            || linked.git_dir == current.git_dir
            || operation(&linked).is_some()
            || operation(current).is_some()
        {
            return Err("The linked worktree changed or has a Git operation in progress.".into());
        }
        let status = self
            .status(&linked, cancel)
            .map_err(|error| error.to_string())?;
        if !status.changes.is_empty()
            || status.head != expected.head
            || status.branch != expected.branch
        {
            return Err("The linked checkout changed or contains local changes. Review it before proceeding.".into());
        }
        let entries = self.index_entries(&linked, None, cancel)?;
        if entries
            .split(|byte| *byte == 0)
            .any(|line| line.starts_with(b"160000 "))
        {
            return Err("Linked worktrees with submodules need separate handling.".into());
        }
        Ok(linked)
    }

    pub fn edit_linked_worktree(
        &self,
        current: &Worktree,
        expected: &WorktreeEntry,
        edit: &WorktreeEdit,
        cancel: &CancelToken,
    ) -> Result<Option<Worktree>> {
        let linked = self.editable_worktree(current, expected, cancel)?;
        let fresh = self.list_worktrees(current, cancel)?;
        let main = fresh
            .iter()
            .find(|entry| entry.main && entry.available)
            .ok_or("The main worktree is unavailable.")?;
        let main = self
            .discover(&main.path, cancel)
            .map_err(|error| error.to_string())?;
        if main.common_dir != current.common_dir {
            return Err("The main worktree moved or changed identity.".into());
        }
        let mut args = match edit {
            WorktreeEdit::Move(target) => {
                if !target.is_absolute()
                    || !target
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
                    || !target.parent().is_some_and(|parent| {
                        matches!(
                            self.discover(parent, cancel),
                            Err(crate::Error::NotRepository)
                        )
                    })
                {
                    return Err("Choose a new folder outside existing Git repositories.".into());
                }
                arguments(&["worktree", "move", "--"])
            }
            WorktreeEdit::Remove => {
                let ignored = self
                    .read(
                        &linked.root,
                        "check ignored worktree files",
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
                if !ignored.is_empty() {
                    return Err("The linked checkout contains ignored files. Preserve them before removing it.".into());
                }
                // Neither status nor Git's own check sees changes to these files.
                if self.has_hidden_entries(&linked, cancel)? {
                    return Err("The linked checkout has files marked assume-unchanged or skip-worktree, so their changes would be lost unseen. Clear the marks in Git and review those files before removing it.".into());
                }
                arguments(&["worktree", "remove", "--"])
            }
        };
        args.push(git_index_argument(&linked.root));
        if let WorktreeEdit::Move(target) = edit {
            args.push(git_index_argument(target));
        }
        self.local_command(&main.root, &args, None, None, cancel)
            .and_then(checked)?;
        let check = CancelToken::default();
        match edit {
            WorktreeEdit::Move(target) => {
                let moved = self
                    .discover(target, &check)
                    .map_err(|_| "Git moved the checkout, but its destination needs inspection.")?;
                if moved.git_dir != linked.git_dir
                    || moved.common_dir != linked.common_dir
                    || !linked
                        .root
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
                {
                    return Err("Git did not verify the identity of the moved checkout. Inspect both locations.".into());
                }
                Ok(Some(moved))
            }
            WorktreeEdit::Remove => {
                if self
                    .list_worktrees(current, &check)?
                    .iter()
                    .any(|entry| entry.path == expected.path)
                    || !linked
                        .root
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
                {
                    return Err(
                        "Git did not verify removal of the linked checkout. Inspect its path."
                            .into(),
                    );
                }
                Ok(None)
            }
        }
    }

    pub fn list_worktrees(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<Vec<WorktreeEntry>> {
        let bytes = self
            .read(
                &worktree.root,
                "list worktrees",
                &["worktree", "list", "--porcelain", "-z"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !bytes.ends_with(b"\0\0") {
            return Err("Git returned an incomplete worktree list.".into());
        }
        let mut entries = Vec::new();
        let mut previous = 0;
        for end in 0..bytes.len() - 1 {
            if bytes[end..end + 2] != [0, 0] || end < previous {
                continue;
            }
            let mut fields = bytes[previous..end].split(|byte| *byte == 0);
            previous = end + 2;
            let path = fields
                .next()
                .and_then(|field| field.strip_prefix(b"worktree "))
                .and_then(|field| std::str::from_utf8(field).ok())
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .ok_or("Git returned an unsupported worktree path.")?;
            let mut branch = None;
            let mut head = None;
            let mut locked = false;
            let mut unavailable = false;
            for field in fields {
                if let Some(name) = field.strip_prefix(b"branch refs/heads/") {
                    branch = Some(
                        std::str::from_utf8(name)
                            .map_err(|_| "Git returned an unsupported branch name.")?
                            .to_owned(),
                    );
                } else if let Some(id) = field.strip_prefix(b"HEAD ") {
                    if !id.iter().all(|byte| *byte == b'0') {
                        head = Some(
                            ObjectId::parse(id, worktree.object_format)
                                .ok_or("Git returned an invalid worktree tip.")?,
                        );
                    }
                } else if field == b"locked" || field.starts_with(b"locked ") {
                    locked = true;
                } else if field == b"bare"
                    || field == b"prunable"
                    || field.starts_with(b"prunable ")
                {
                    unavailable = true;
                }
            }
            let resolved = if unavailable {
                None
            } else {
                path.canonicalize().ok()
            };
            entries.push(WorktreeEntry {
                path,
                branch,
                head,
                locked,
                current: resolved.as_ref() == Some(&worktree.root),
                main: entries.is_empty(),
                available: resolved.is_some_and(|path| path.is_dir()),
            });
        }
        Ok(entries)
    }

    pub fn add_linked_worktree(
        &self,
        worktree: &Worktree,
        target: &Path,
        branch: &str,
        base: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<()> {
        if operation(worktree).is_some()
            || self
                .status(worktree, cancel)
                .map_err(|error| error.to_string())?
                .head
                .as_ref()
                != Some(base)
        {
            return Err(
                "The starting commit or repository state changed. Review the worktree again."
                    .into(),
            );
        }
        if !target.is_absolute()
            || !target
                .symlink_metadata()
                .is_err_and(|error| error.kind() == ErrorKind::NotFound)
            || target.starts_with(&worktree.root)
            || target.starts_with(&worktree.common_dir)
            || !target.parent().is_some_and(|parent| {
                matches!(
                    self.discover(parent, cancel),
                    Err(crate::Error::NotRepository)
                )
            })
        {
            return Err("Choose a new folder outside existing Git repositories.".into());
        }
        if branch.is_empty()
            || branch.starts_with('-')
            || branch.starts_with("refs/")
            || self
                .read(
                    &worktree.root,
                    "validate worktree branch",
                    &["check-ref-format", &format!("refs/heads/{branch}")],
                    cancel,
                )
                .is_err()
        {
            return Err("Enter a valid new branch name.".into());
        }
        let mut args = arguments(&["worktree", "add", "--no-guess-remote", "-b", branch, "--"]);
        args.push(git_index_argument(target));
        args.push(base.as_str().into());
        self.local_command(&worktree.root, &args, None, None, cancel).and_then(checked)
            .map_err(|message| format!("Git could not create the worktree. Inspect the destination before retrying. {message}"))?;
        let check = CancelToken::default();
        let created = self.discover(target, &check).map_err(
            |_| "Git created a destination that could not be opened. Inspect it before retrying.",
        )?;
        let status = self
            .status(&created, &check)
            .map_err(|error| error.to_string())?;
        if created.common_dir != worktree.common_dir
            || status.head.as_ref() != Some(base)
            || status.branch.as_deref() != Some(branch)
        {
            return Err("Git created a worktree with an unexpected identity. Inspect the destination before retrying.".into());
        }
        Ok(())
    }
}
