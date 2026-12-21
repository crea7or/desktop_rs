use super::{Error, Git, decode_path, parse};
use desktop_core::{
    CancelToken, ChangeKind, ConflictSide, DiffError, DiffQuery, DiffReview, GitPath, ObjectId,
    Worktree, diff,
};
use std::{
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

mod images;

impl Git {
    pub fn diff_review(
        &self,
        worktree: &Worktree,
        query: &DiffQuery,
        cancel: &CancelToken,
    ) -> Result<DiffReview, DiffError> {
        self.diff_review_with_limit(worktree, query, false, cancel)
    }

    pub fn diff_review_with_limit(
        &self,
        worktree: &Worktree,
        query: &DiffQuery,
        expanded_limit: bool,
        cancel: &CancelToken,
    ) -> Result<DiffReview, DiffError> {
        let path = relative_path(query.path())?;
        let mut guard = None;
        let mut staged_guard = None;
        let mut no_index = false;
        let mut args: Vec<OsString> = vec!["diff".into()];
        let basis;
        let mut selection_unavailable = Some("This review is read-only.");
        let mut extra_path = None;
        match query {
            DiffQuery::Worktree {
                head,
                change,
                conflict,
            } => {
                self.expect_head(&worktree.root, head.as_ref(), cancel)
                    .map_err(review_error)?;
                let primary = worktree_path(&worktree.root, &path)?;
                let original = change.original.as_ref().map(relative_path).transpose()?;
                let mut checked = vec![primary.clone(), worktree.git_dir.join("index")];
                if let Some(original) = &original {
                    checked.push(worktree_path(&worktree.root, original)?);
                }
                let files = stamp(&checked)?;
                let attrs = self.attributes(worktree, &path, cancel)?;
                let filter = attrs.split(|byte| *byte == 0).nth(2).unwrap_or_default();
                if change.kind != ChangeKind::Untracked
                    && !filter.is_empty()
                    && filter != b"unset"
                    && filter != b"unspecified"
                {
                    return Err(DiffError::Unavailable("This path uses a Git clean filter. Review the committed versions in History.".into()));
                }
                guard = Some((head.as_ref(), checked, files, attrs.clone()));
                let converted = attrs
                    .split(|byte| *byte == 0)
                    .skip(2)
                    .step_by(3)
                    .any(|value| !value.is_empty() && value != b"unspecified" && value != b"unset");
                match change.kind {
                    ChangeKind::Conflicted => {
                        let (arg, label, stage) = match conflict {
                            ConflictSide::Base => ("--base", "Working file to merge base", b"1"),
                            ConflictSide::Ours => ("--ours", "Working file to our side", b"2"),
                            ConflictSide::Theirs => {
                                ("--theirs", "Working file to their side", b"3")
                            }
                        };
                        self.expect_conflict_stage(worktree, &path, stage, cancel)?;
                        args.push(arg.into());
                        args.push("-R".into());
                        basis = label;
                        selection_unavailable = Some("Conflict previews are for review only.");
                    }
                    ChangeKind::Untracked => {
                        no_index = true;
                        basis = "Empty file to working file";
                        selection_unavailable = Some("New files use whole-file selection.");
                    }
                    _ if head.is_none() && change.submodule.is_none() => {
                        if !primary.exists() && !primary.is_symlink() {
                            return document(
                                Vec::new(),
                                "Empty tree to working file",
                                Some("No working file is present."),
                            );
                        }
                        no_index = true;
                        basis = "Empty tree to working file";
                        selection_unavailable = Some("New files use whole-file selection.");
                    }
                    _ => {
                        if let Some(head) = head {
                            args.push(head.as_str().into());
                            basis = "HEAD to working tree";
                        } else {
                            args.push("--cached".into());
                            basis = "Empty tree to index";
                        }
                        extra_path = original;
                        selection_unavailable = if change.submodule.is_some() {
                            Some("Submodules use whole-file selection.")
                        } else if change.kind == ChangeKind::Renamed {
                            Some("Renames and copies use whole-file selection.")
                        } else if converted {
                            Some("Git attributes apply to this path. Review the whole file.")
                        } else {
                            None
                        };
                    }
                }
                if no_index {
                    let metadata =
                        fs::symlink_metadata(&primary).map_err(|error| file_error(&error))?;
                    if !(metadata.is_file() || metadata.file_type().is_symlink()) {
                        return Err(DiffError::Unavailable("This path is a directory. Open it as a repository to review its contents.".into()));
                    }
                    if metadata.len()
                        > if expanded_limit {
                            diff::MAX_BYTES as u64
                        } else {
                            1024 * 1024
                        }
                    {
                        return Err(DiffError::Large);
                    }
                    args.push("--no-index".into());
                }
            }
            DiffQuery::Staged { head, change } => {
                if !change.is_staged() || change.kind == ChangeKind::Conflicted {
                    return Err(DiffError::Unavailable(
                        "This path has no resolved staged change.".into(),
                    ));
                }
                self.expect_head(&worktree.root, head.as_ref(), cancel)
                    .map_err(review_error)?;
                staged_guard = Some((
                    head,
                    self.staged_basis(worktree, None, cancel)
                        .map_err(DiffError::Unavailable)?,
                ));
                extra_path = change.original.as_ref().map(relative_path).transpose()?;
                args.push("--cached".into());
                if let Some(head) = head {
                    args.push(head.as_str().into());
                }
                basis = "Staged index";
            }
            DiffQuery::Commit {
                id, first_parent, ..
            } => {
                if let Some(parent) = first_parent {
                    args.extend([parent.as_str().into(), id.as_str().into()]);
                    basis = "First parent to commit";
                } else if worktree.shallow {
                    return Err(DiffError::Unavailable(
                        "The commit's parent is unavailable in this shallow checkout.".into(),
                    ));
                } else {
                    args = vec![
                        "diff-tree".into(),
                        "--root".into(),
                        "--no-commit-id".into(),
                        "-r".into(),
                        id.as_str().into(),
                    ];
                    basis = "Empty tree to root commit";
                }
            }
            DiffQuery::Revisions { base, tip, .. } => {
                let base = if let Some(base) = base {
                    base.clone()
                } else {
                    if worktree.shallow {
                        return Err(DiffError::Unavailable(
                            "The range starts at an unavailable shallow parent.".into(),
                        ));
                    }
                    let empty = self
                        .output_with_input(
                            &worktree.root,
                            "empty tree",
                            &["hash-object", "-t", "tree", "--stdin"],
                            Some(Vec::new()),
                            cancel,
                        )
                        .map_err(review_error)?;
                    if !empty.status.success() {
                        return Err(review_error(Error::Git("empty tree", empty.status.code())));
                    }
                    let value =
                        parse::one_line(&empty.stdout, "empty tree").map_err(review_error)?;
                    ObjectId::parse(value, worktree.object_format)
                        .ok_or_else(|| review_error(Error::Malformed("empty tree")))?
                };
                args.extend([base.as_str().into(), tip.as_str().into()]);
                basis = "Base revision to tip";
            }
            DiffQuery::MergeBase { base, tip, .. } => {
                let bytes = self
                    .read(
                        &worktree.root,
                        "merge base",
                        &["merge-base", base.as_str(), tip.as_str()],
                        cancel,
                    )
                    .map_err(review_error)?;
                let line = parse::one_line(&bytes, "merge base").map_err(review_error)?;
                let common = ObjectId::parse(line, worktree.object_format)
                    .ok_or_else(|| review_error(Error::Malformed("merge base")))?;
                args.extend([common.as_str().into(), tip.as_str().into()]);
                basis = "Merge base to tip";
            }
        }
        // Place flags before revision arguments for all of Git's diff modes.
        args.splice(
            1..1,
            [
                "--patch",
                "--full-index",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--submodule=short",
                "--ignore-submodules=none",
                "--diff-algorithm=myers",
                "--unified=64",
                "--output-indicator-new=+",
                "--output-indicator-old=-",
                "--output-indicator-context= ",
            ]
            .into_iter()
            .map(OsString::from),
        );
        args.push("--".into());
        if no_index {
            args.push("/dev/null".into());
        }
        if let Some(original) = extra_path {
            args.push(original.into_os_string());
        }
        args.push(path.clone().into_os_string());
        let output = self
            .output_with_args(
                &worktree.root,
                if expanded_limit {
                    "large file diff"
                } else {
                    "file diff"
                },
                args,
                None,
                cancel,
            )
            .map_err(review_error)?;
        if !(output.status.success() || no_index && output.status.code() == Some(1)) {
            return Err(review_error(Error::Git("file diff", output.status.code())));
        }
        let mut review = document(output.stdout, basis, selection_unavailable)?;
        if images::is_image_path(&path) {
            review.images = Some(self.review_images(worktree, query, &path, cancel).map_err(
                |error| match error {
                    DiffError::Large => "The image exceeds the encoded size limit.".into(),
                    DiffError::Changed => {
                        "The image changed during review. Refresh to retry.".into()
                    }
                    DiffError::Unavailable(message) => message,
                },
            ));
        }
        if let Some((head, checked, files, attrs)) = guard {
            self.expect_head(&worktree.root, head, cancel)
                .map_err(review_error)?;
            if stamp(&checked)? != files || self.attributes(worktree, &path, cancel)? != attrs {
                return Err(DiffError::Changed);
            }
        }
        if let Some((head, index)) = staged_guard {
            self.expect_head(&worktree.root, head.as_ref(), cancel)
                .map_err(review_error)?;
            if self
                .staged_basis(worktree, None, cancel)
                .map_err(DiffError::Unavailable)?
                != index
            {
                return Err(DiffError::Changed);
            }
        }
        Ok(review)
    }

    pub(crate) fn attributes(
        &self,
        worktree: &Worktree,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, DiffError> {
        let args = [
            "check-attr",
            "-z",
            "filter",
            "working-tree-encoding",
            "diff",
            "text",
            "eol",
            "--",
        ]
        .into_iter()
        .map(OsString::from)
        .chain([path.as_os_str().into()]);
        let result = self
            .output_with_args(&worktree.root, "diff attributes", args, None, cancel)
            .map_err(review_error)?;
        if !result.status.success() {
            return Err(review_error(Error::Git(
                "diff attributes",
                result.status.code(),
            )));
        }
        Ok(result.stdout)
    }

    fn expect_conflict_stage(
        &self,
        worktree: &Worktree,
        path: &Path,
        stage: &[u8],
        cancel: &CancelToken,
    ) -> Result<(), DiffError> {
        let args = ["--literal-pathspecs", "ls-files", "--unmerged", "-z", "--"]
            .into_iter()
            .map(OsString::from)
            .chain([path.as_os_str().into()]);
        let output = self
            .output_with_args(&worktree.root, "conflict stages", args, None, cancel)
            .map_err(review_error)?;
        if !output.status.success() {
            return Err(review_error(Error::Git(
                "conflict stages",
                output.status.code(),
            )));
        }
        if output.stdout.split(|byte| *byte == 0).any(|record| {
            let header = record
                .split(|byte| *byte == b'\t')
                .next()
                .unwrap_or_default();
            header.split(|byte| *byte == b' ').nth(2) == Some(stage)
        }) {
            Ok(())
        } else {
            Err(DiffError::Unavailable(
                "This side has no file in the conflict index. Choose another side.".into(),
            ))
        }
    }
}

pub(super) fn relative_path(path: &GitPath) -> Result<PathBuf, DiffError> {
    let path = decode_path(path.bytes()).map_err(review_error)?;
    if path.as_os_str().is_empty()
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(DiffError::Unavailable(
            "Git returned a path that cannot be opened in this worktree.".into(),
        ));
    }
    Ok(path)
}

pub(super) fn worktree_path(root: &Path, path: &Path) -> Result<PathBuf, DiffError> {
    // Git may report a deleted file whose containing directory no longer exists.
    // Validate the nearest existing parent without following the final file symlink.
    let full = root.join(path);
    for parent in full.parent().into_iter().flat_map(Path::ancestors) {
        match parent.canonicalize() {
            Ok(parent) if parent.starts_with(root) => return Ok(full),
            Ok(_) => {
                return Err(DiffError::Unavailable(
                    "The path leaves this worktree.".into(),
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(file_error(&error)),
        }
    }
    Err(DiffError::Changed)
}

type Stamp = Option<(u64, SystemTime, bool)>;

fn stamp(paths: &[PathBuf]) -> Result<Vec<Stamp>, DiffError> {
    paths
        .iter()
        .map(|path| match fs::symlink_metadata(path) {
            Ok(metadata) => Ok(Some((
                metadata.len(),
                metadata.modified().map_err(|error| file_error(&error))?,
                metadata.file_type().is_symlink(),
            ))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(file_error(&error)),
        })
        .collect()
}

fn file_error(error: &io::Error) -> DiffError {
    if error.kind() == io::ErrorKind::NotFound {
        DiffError::Changed
    } else {
        DiffError::Unavailable(
            "The file could not be read. Check its permissions and location.".into(),
        )
    }
}

fn review_error(error: Error) -> DiffError {
    match error {
        Error::ChangedWhileReading | Error::Missing | Error::Cancelled => DiffError::Changed,
        Error::OutputLimit(_) => DiffError::Large,
        _ => DiffError::Unavailable(error.to_string()),
    }
}

fn document(
    bytes: Vec<u8>,
    basis: &'static str,
    selection_unavailable: Option<&'static str>,
) -> Result<DiffReview, DiffError> {
    let document = diff::Document::parse(bytes).map_err(|error| match error {
        diff::ParseError::TooLarge => DiffError::Large,
        diff::ParseError::Malformed => DiffError::Unavailable(error.to_string()),
    })?;
    let selection_unavailable = selection_unavailable.or_else(|| {
        (!document.supports_lines()).then_some("This change uses whole-file selection.")
    });
    Ok(DiffReview {
        document,
        selection_unavailable,
        basis,
        images: None,
    })
}
