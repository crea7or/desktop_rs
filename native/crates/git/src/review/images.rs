use super::*;
use desktop_core::DiffImages;
use std::io::Read;

pub(super) fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "dds"
            )
        })
}

impl Git {
    pub(super) fn review_images(
        &self,
        worktree: &Worktree,
        query: &DiffQuery,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<DiffImages, DiffError> {
        let before;
        let after;
        match query {
            DiffQuery::Worktree { head, change, .. } => {
                if change.kind == ChangeKind::Conflicted {
                    return Err(DiffError::Unavailable(
                        "Image comparison is unavailable for unresolved index stages.".into(),
                    ));
                }
                let original = change.original.as_ref().map(relative_path).transpose()?;
                before = if change.kind == ChangeKind::Untracked {
                    None
                } else {
                    self.tree_image(
                        worktree,
                        head.as_ref(),
                        original.as_deref().unwrap_or(path),
                        cancel,
                    )?
                };
                let file = worktree_path(&worktree.root, path)?;
                after = match fs::symlink_metadata(&file) {
                    Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {
                        let mut bytes = Vec::new();
                        fs::File::open(file)
                            .map_err(|error| file_error(&error))?
                            .take(diff::MAX_BYTES as u64 + 1)
                            .read_to_end(&mut bytes)
                            .map_err(|error| file_error(&error))?;
                        if bytes.len() > diff::MAX_BYTES {
                            return Err(DiffError::Large);
                        }
                        Some(bytes)
                    }
                    Ok(_) => None,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                    Err(error) => return Err(file_error(&error)),
                };
            }
            DiffQuery::Staged { head, change } => {
                let original = change.original.as_ref().map(relative_path).transpose()?;
                before = self.tree_image(
                    worktree,
                    head.as_ref(),
                    original.as_deref().unwrap_or(path),
                    cancel,
                )?;
                after = match self
                    .indexed_regular_blob(worktree, path, cancel)
                    .map_err(review_error)?
                {
                    Some((_, id)) => Some(
                        self.read(
                            &worktree.root,
                            "image blob",
                            &["cat-file", "blob", id.as_str()],
                            cancel,
                        )
                        .map_err(review_error)?,
                    ),
                    None => None,
                };
            }
            DiffQuery::Commit {
                first_parent, id, ..
            } => {
                before = self.tree_image(worktree, first_parent.as_ref(), path, cancel)?;
                after = self.tree_image(worktree, Some(id), path, cancel)?;
            }
            DiffQuery::Revisions { base, tip, .. } => {
                before = self.tree_image(worktree, base.as_ref(), path, cancel)?;
                after = self.tree_image(worktree, Some(tip), path, cancel)?;
            }
            DiffQuery::MergeBase { base, tip, .. } => {
                let common = self
                    .read(
                        &worktree.root,
                        "merge base",
                        &["merge-base", base.as_str(), tip.as_str()],
                        cancel,
                    )
                    .map_err(review_error)?;
                let line = parse::one_line(&common, "merge base").map_err(review_error)?;
                let id = ObjectId::parse(line, worktree.object_format)
                    .ok_or_else(|| review_error(Error::Malformed("merge base")))?;
                before = self.tree_image(worktree, Some(&id), path, cancel)?;
                after = self.tree_image(worktree, Some(tip), path, cancel)?;
            }
        }
        Ok(DiffImages { before, after })
    }

    fn tree_image(
        &self,
        worktree: &Worktree,
        tree: Option<&ObjectId>,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<Vec<u8>>, DiffError> {
        let Some(tree) = tree else { return Ok(None) };
        let args = ["ls-tree", "-z", tree.as_str(), "--"]
            .into_iter()
            .map(OsString::from)
            .chain([path.as_os_str().into()]);
        let output = self
            .output_with_args(&worktree.root, "image path", args, None, cancel)
            .map_err(review_error)?;
        if !output.status.success() {
            return Err(review_error(Error::Git("image path", output.status.code())));
        }
        if output.stdout.is_empty() {
            return Ok(None);
        }
        let tab = output
            .stdout
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or_else(|| review_error(Error::Malformed("image path")))?;
        let mut fields = output.stdout[..tab].split(|byte| *byte == b' ');
        let mode = fields.next();
        if !matches!(mode, Some(b"100644" | b"100755")) || fields.next() != Some(b"blob") {
            return Ok(None);
        }
        let id = fields
            .next()
            .and_then(|value| ObjectId::parse(value, worktree.object_format))
            .ok_or_else(|| review_error(Error::Malformed("image object")))?;
        self.read(
            &worktree.root,
            "image blob",
            &["cat-file", "blob", id.as_str()],
            cancel,
        )
        .map(Some)
        .map_err(review_error)
    }
}
