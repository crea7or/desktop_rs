use super::{Git, Result, arguments, checked, commit, read_limited, review};
use desktop_core::{
    CancelToken, CapturedConflict, ConflictResolution, ConflictSuggestion, DeletedSide, GitPath,
    LocalOutcome, MAX_CONFLICT_BYTES, MAX_CONFLICT_FILES, ObjectId, OperationDetails,
    OperationStep, Status, Worktree,
};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

impl Git {
    pub fn capture_conflict_suggestion(
        &self,
        worktree: &Worktree,
        expected: &Status,
        operation: &OperationDetails,
        path: &GitPath,
        snapshot_id: String,
        cancel: &CancelToken,
    ) -> Result<CapturedConflict> {
        let recursive_pull = self.recursive_conflict_record(worktree, operation)?;
        let step = OperationStep::Stage(path.clone());
        let review = self.review_operation_step(worktree, &step, operation, expected, cancel)?;
        self.check_conflict_attributes(worktree, path, cancel)?;
        let target = target_path(worktree, path)?;
        let contents = read_limited(&target, MAX_CONFLICT_BYTES as u64)?
            .ok_or("Restore the conflicted working file before requesting a suggestion.")?;
        let deleted_side = self.conflict_sides(worktree, path, &contents, cancel)?;
        let contents = String::from_utf8(contents)
            .map_err(|_| "Conflict assistance requires a UTF-8 working file.")?;
        if self.review_operation_step(worktree, &step, operation, expected, cancel)? != review
            || self.recursive_conflict_record(worktree, operation)? != recursive_pull
        {
            return Err("The conflict changed during capture. Review the refreshed file.".into());
        }
        if read_limited(&target, MAX_CONFLICT_BYTES as u64)?.as_deref() != Some(contents.as_bytes())
        {
            return Err(
                "The conflict contents changed during capture. Review the refreshed file.".into(),
            );
        }
        CapturedConflict::new(review, snapshot_id, contents, deleted_side, recursive_pull)
    }

    fn check_conflict_attributes(
        &self,
        worktree: &Worktree,
        path: &GitPath,
        cancel: &CancelToken,
    ) -> Result<()> {
        let relative =
            review::relative_path(path).map_err(|_| "The conflict path is unsupported.")?;
        let mut args = arguments(&[
            "check-attr",
            "-z",
            "diff",
            "merge",
            "filter",
            "working-tree-encoding",
            "--",
        ]);
        args.push(relative.into_os_string());
        let output = self
            .output_with_args(&worktree.root, "conflict attributes", args, None, cancel)
            .map_err(|error| error.to_string())
            .and_then(checked)?;
        let Some(entries) = output.stdout.strip_suffix(b"\0") else {
            return Err("Git did not report the conflict file's attributes.".into());
        };
        let fields = entries.split(|byte| *byte == 0).collect::<Vec<_>>();
        if fields.len() != 12
            || fields.as_chunks::<3>().0.iter().any(|entry| {
                entry[0] != path.bytes()
                    || match entry[1] {
                        b"diff" => entry[2] == b"unset",
                        b"merge" => !matches!(entry[2], b"unspecified" | b"set" | b"text"),
                        b"filter" | b"working-tree-encoding" => {
                            !matches!(entry[2], b"unspecified" | b"unset")
                        }
                        _ => true,
                    }
            })
        {
            return Err(
                "Binary, custom merge and converted conflict files require manual resolution."
                    .into(),
            );
        }
        Ok(())
    }

    // Validate that the index contains only regular conflict stages for this path.
    // A deleted-side suggestion can only remove a byte-for-byte recoverable blob.
    fn conflict_sides(
        &self,
        worktree: &Worktree,
        path: &GitPath,
        current: &[u8],
        cancel: &CancelToken,
    ) -> Result<Option<DeletedSide>> {
        let relative =
            review::relative_path(path).map_err(|_| "The conflict path is unsupported.")?;
        let mut args = arguments(&["--literal-pathspecs", "ls-files", "--unmerged", "-z", "--"]);
        args.push(relative.into_os_string());
        let entries = self
            .local_command(&worktree.root, &args, None, None, cancel)
            .and_then(checked)?;
        let mut stages = [None, None, None];
        for record in entries
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let tab = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or("Git returned invalid conflict stages.")?;
            let header = &record[..tab];
            let reported = &record[tab + 1..];
            let fields = header.split(|byte| *byte == b' ').collect::<Vec<_>>();
            let [mode, oid, stage] = fields.as_slice() else {
                return Err("Git returned invalid conflict stages.".into());
            };
            if reported != path.bytes() || !matches!(*mode, b"100644" | b"100755") {
                return Err("This conflict is not a regular file. Resolve it manually.".into());
            }
            let slot = match *stage {
                b"1" => &mut stages[0],
                b"2" => &mut stages[1],
                b"3" => &mut stages[2],
                _ => return Err("Git returned invalid conflict stages.".into()),
            };
            let object = ObjectId::parse(oid, worktree.object_format)
                .ok_or("Git returned an invalid conflict blob ID.")?;
            if slot.replace(object).is_some() {
                return Err("Git returned duplicate conflict stages.".into());
            }
        }
        let (deleted, retained) = match &stages {
            [_, Some(_), Some(_)] => return Ok(None),
            [Some(_), None, Some(id)] => (DeletedSide::Ours, id),
            [Some(_), Some(id), None] => (DeletedSide::Theirs, id),
            _ => return Err("This conflict type requires manual resolution.".into()),
        };
        let original = self
            .read(
                &worktree.root,
                "retained conflict blob",
                &["cat-file", "blob", retained.as_str()],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if current != original {
            return Err("The remaining side has working edits or conversion. Resolve it manually to preserve those bytes.".into());
        }
        Ok(Some(deleted))
    }

    pub(super) fn apply_conflict_suggestions(
        &self,
        worktree: &Worktree,
        expected: &Status,
        suggestions: &[ConflictSuggestion],
        cancel: &CancelToken,
    ) -> LocalOutcome {
        if suggestions.is_empty() || suggestions.len() > MAX_CONFLICT_FILES {
            return LocalOutcome::Refused("Choose a supported set of conflict resolutions.".into());
        }
        let mut applied = Vec::new();
        let result = (|| -> Result<()> {
            let index_path = worktree.git_dir.join("index");
            let index = commit::read_index(&index_path)?;
            let _lock = commit::IndexLock::acquire(&index_path, &index)?;
            let verify = |suggestion, path| {
                if commit::read_index(&index_path)? != index {
                    return Err("The Git index changed after review.".into());
                }
                self.verify_conflict_suggestion(worktree, expected, suggestion, path, cancel)
            };
            let mut seen = HashSet::new();
            let mut prepared = Vec::with_capacity(suggestions.len());
            for suggestion in suggestions {
                let OperationStep::Stage(path) = &suggestion.review.step else {
                    return Err("The suggestion has no reviewed file.".into());
                };
                if !seen.insert(path) {
                    return Err("A conflict file was selected more than once.".into());
                }
                verify(suggestion, path).map_err(|error| format!("{path}. {error}"))?;
                let target = target_path(worktree, path)?;
                let replacement = match &suggestion.resolution {
                    ConflictResolution::Text(text) => {
                        let permissions = fs::symlink_metadata(&target)
                            .map_err(|_| format!("{path} disappeared."))?
                            .permissions();
                        Some(
                            prepare_file(&worktree.git_dir, text, permissions)
                                .map_err(|error| format!("{path}. {error}"))?,
                        )
                    }
                    _ => None,
                };
                prepared.push((path, target, suggestion, replacement));
            }
            for (path, target, suggestion, replacement) in prepared {
                verify(suggestion, path).map_err(|error| format!("{path}. {error}"))?;
                match &suggestion.resolution {
                    ConflictResolution::Text(_) => {
                        replacement
                            .expect("text replacement prepared")
                            .persist(&target)
                            .map_err(|_| format!("Could not replace {path}."))?;
                    }
                    ConflictResolution::Keep => {}
                    ConflictResolution::Delete => {
                        fs::remove_file(&target).map_err(|_| format!("Could not remove {path}."))?
                    }
                }
                applied.push(path.to_string());
            }
            Ok(())
        })();
        match result {
            Ok(()) => LocalOutcome::Applied(format!(
                "Applied {} conflict suggestion{}. Mark the files as resolved when ready.",
                applied.len(),
                if applied.len() == 1 { "" } else { "s" },
            )),
            Err(error) if applied.is_empty() => LocalOutcome::Refused(error),
            Err(error) => LocalOutcome::Inspect(format!(
                "Applied {} before stopping. {error}",
                applied.join(", "),
            )),
        }
    }

    fn verify_conflict_suggestion(
        &self,
        worktree: &Worktree,
        expected: &Status,
        suggestion: &ConflictSuggestion,
        path: &GitPath,
        cancel: &CancelToken,
    ) -> Result<()> {
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if status.head != expected.head || status.branch != expected.branch {
            return Err("The checked-out branch or commit changed after review.".into());
        }
        let current = self.capture_conflict_suggestion(
            worktree,
            &status,
            &suggestion.review.operation,
            path,
            String::new(),
            cancel,
        )?;
        if current.review != suggestion.review
            || current.recursive_pull != suggestion.recursive_pull
            || current.contents != suggestion.before
            || cancel.is_cancelled()
        {
            return Err(
                "The conflict, file or index changed after review. Request a new suggestion."
                    .into(),
            );
        }
        if matches!(suggestion.resolution, ConflictResolution::Text(_))
            != current.prompt.deleted_side.is_none()
        {
            return Err("The reviewed conflict type changed.".into());
        }
        Ok(())
    }
}

fn target_path(worktree: &Worktree, path: &GitPath) -> Result<PathBuf> {
    let relative = review::relative_path(path).map_err(|_| "The conflict path is unsupported.")?;
    review::worktree_path(&worktree.root, &relative)
        .map_err(|_| "The conflict path is unavailable or leaves the worktree.".into())
}

fn prepare_file(
    private_directory: &Path,
    text: &str,
    permissions: fs::Permissions,
) -> Result<tempfile::NamedTempFile> {
    let mut file = tempfile::NamedTempFile::new_in(private_directory)
        .map_err(|_| "Could not prepare the working-file replacement.")?;
    file.write_all(text.as_bytes())
        .and_then(|()| file.as_file().set_permissions(permissions))
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| "Could not prepare the working-file contents.")?;
    Ok(file)
}
