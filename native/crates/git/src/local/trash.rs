#[cfg(windows)]
use super::git_index_argument;
use super::{Result, arguments, checked, commit, object, operation, read_limited};
use crate::{Git, review};
use desktop_core::{
    CancelToken, ChangeKind, DiscardSource, GitPath, LocalAction, LocalOutcome, LocalRequest,
    ObjectId, StagedBasis, Worktree,
};
use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

impl Git {
    pub fn discard_files(
        &self,
        worktree: &Worktree,
        request: &LocalRequest,
        cancel: &CancelToken,
        recycle: impl Fn(&Path) -> Result<()>,
    ) -> LocalOutcome {
        let LocalAction::DiscardFiles {
            paths,
            basis: Some(basis),
            index: Some(index),
            source,
        } = &request.action
        else {
            return LocalOutcome::Refused("Review a whole-file discard selection first.".into());
        };
        let expected = &request.expected;
        let staged = *source == DiscardSource::Head;
        let evaluate = |path: &Path| discard_path(&worktree.root, path);
        let prepare = || -> Result<_> {
            self.expect_local(worktree, expected, cancel)?;
            if paths.is_empty()
                || self.whole_basis(worktree, expected, paths, cancel)? != *basis
                || self.staged_basis(worktree, None, cancel)? != *index
            {
                return Err(
                    "The selected working files or the Git index changed after review.".into(),
                );
            }
            let mut targets = Vec::new();
            let mut seen = HashSet::new();
            for (position, change) in paths.iter().enumerate() {
                if !source.supports(change) {
                    return Err("The selection contains an unsupported discard path. Submodules and conflicts require separate handling.".into());
                }
                let origin = change
                    .original
                    .as_ref()
                    .filter(|_| staged && change.index == b'R');
                for (name, reviewed) in std::iter::once((&change.path, Some(position)))
                    .chain(origin.map(|name| (name, None)))
                {
                    let relative = review::relative_path(name)
                        .map_err(|_| "A selected file name is unavailable.")?;
                    let full = evaluate(&relative)?;
                    let key = if cfg!(windows) {
                        String::from_utf8_lossy(name.bytes())
                            .to_lowercase()
                            .into_bytes()
                    } else {
                        name.bytes().to_vec()
                    };
                    if !seen.insert(key) {
                        return Err("Selected discard paths overlap or differ only by case.".into());
                    }
                    let current = current_path(&full)?;
                    if reviewed.is_none() && current != Existing::Missing {
                        return Err(format!(
                            "The staged rename source {name} has been recreated. Preserve it or move it before discarding the rename."
                        ));
                    }
                    if staged && change.index == b'D' && current != Existing::Missing {
                        return Err(format!(
                            "The staged deletion path {name} has been recreated. Preserve it or move it before restoring the deletion."
                        ));
                    }
                    targets.push(Target {
                        name,
                        relative,
                        full,
                        reviewed,
                        current,
                        restore: None,
                    });
                }
            }
            let snapshot = if staged {
                Some(self.prepare_index_discard(
                    worktree,
                    expected.head.as_ref(),
                    &targets,
                    index,
                    cancel,
                )?)
            } else {
                None
            };
            let private = snapshot.as_ref().map(DiscardIndex::path);
            let entries = self.index_entries(worktree, private.as_deref(), cancel)?;
            let indexed: HashMap<_, _> = entries
                .split(|byte| *byte == 0)
                .filter_map(|entry| {
                    let separator = entry.iter().position(|byte| *byte == b'\t')?;
                    Some((&entry[separator + 1..], &entry[..separator]))
                })
                .collect();
            self.expect_local(worktree, expected, cancel)?;
            for target in &mut targets {
                if let Some(entry) = indexed.get(target.name.bytes()) {
                    let [mode, oid, b"0"] =
                        entry.split(|byte| *byte == b' ').collect::<Vec<_>>()[..]
                    else {
                        return Err(
                            "The restore index contains an invalid or unresolved entry.".into()
                        );
                    };
                    let object = ObjectId::parse(oid, worktree.object_format)
                        .ok_or("The restore index contains an invalid object.")?;
                    target.restore =
                        Some(self.prepare_restore(worktree, target, mode, &object, cancel)?);
                } else if !staged
                    && target
                        .reviewed
                        .is_some_and(|position| paths[position].kind != ChangeKind::Untracked)
                {
                    return Err("The Git index does not contain the reviewed file.".into());
                }
            }
            if self.staged_basis(worktree, None, cancel)? != *index {
                return Err("The Git index changed during discard preparation.".into());
            }
            Ok((targets, snapshot))
        };
        let (targets, snapshot) = match prepare() {
            Ok(prepared) => prepared,
            Err(error) => return LocalOutcome::Refused(error),
        };
        let recovery_ref = match &snapshot {
            Some(snapshot) => match self.archive_index_discard(worktree, snapshot, cancel) {
                Ok(reference) => format!(" Prior staged tree: {reference}."),
                Err(error) => return LocalOutcome::Refused(error),
            },
            None => String::new(),
        };
        let count = targets.len();
        for (position, target) in targets.into_iter().enumerate() {
            let Target {
                name,
                relative,
                full: path,
                reviewed,
                current,
                restore,
            } = target;
            let mut recovery = None;
            let execute = (|| -> Result<()> {
                self.expect_head(&worktree.root, expected.head.as_ref(), cancel)
                    .map_err(|error| error.to_string())?;
                if cancel.is_cancelled() || operation(worktree).is_some() {
                    return Err("Git operation state changed.".into());
                }
                let verify = || -> Result<()> {
                    evaluate(&relative)?;
                    if current_path(&path)? != current {
                        return Err("The working path changed after review.".into());
                    }
                    if let Some(reviewed) = reviewed {
                        let captured = self.whole_basis(
                            worktree,
                            expected,
                            std::slice::from_ref(&paths[reviewed]),
                            cancel,
                        )?;
                        if captured.0.first() != basis.0.get(reviewed) {
                            return Err("The working file changed after review.".into());
                        }
                    }
                    if self.staged_basis(worktree, None, cancel)? != *index {
                        return Err(
                            "The Git index changed after review. Review the working tree again."
                                .into(),
                        );
                    }
                    Ok(())
                };
                verify()?;
                match current {
                    Existing::Regular => {
                        let bytes = read_limited(&path, 64 * 1024 * 1024)?
                            .ok_or("The working file is no longer available.")?;
                        let backup = save_backup(worktree, name, &bytes)?;
                        verify()?;
                        recovery = Some(backup.keep().join("original"));
                        recycle(&path)?;
                    }
                    Existing::Symlink => {
                        let link = fs::read_link(&path)
                            .map_err(|_| "Could not read the symbolic link.")?;
                        let backup =
                            save_backup(worktree, name, link.as_os_str().as_encoded_bytes())?;
                        verify()?;
                        fs::rename(&path, backup.path().join("link")).map_err(
                            |_| "Could not move the symbolic link to the recovery folder.",
                        )?;
                        recovery = Some(backup.keep().join("link"));
                    }
                    Existing::Missing => {}
                }
                if !path
                    .symlink_metadata()
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                {
                    return Err(
                        "A file exists at the expected restore destination. It was left in place."
                            .into(),
                    );
                }
                if let Some((restore, folders)) = restore {
                    if self.staged_basis(worktree, None, cancel)? != *index {
                        return Err(
                            "The Git index changed during recycling. The original copy was kept."
                                .into(),
                        );
                    }
                    for folder in folders.iter().rev() {
                        let relative_folder = folder
                            .strip_prefix(&worktree.root)
                            .map_err(|_| "A missing restore folder is outside the working tree.")?;
                        evaluate(relative_folder)?;
                        match fs::create_dir(folder) {
                            Ok(()) => {}
                            Err(error) if error.kind() == io::ErrorKind::AlreadyExists
                                && folder.canonicalize().is_ok_and(|resolved| resolved == *folder && resolved.is_dir()) => {}
                            Err(_) => return Err("Could not create a missing restore folder without replacing an existing entry.".into()),
                        }
                    }
                    evaluate(&relative)?;
                    self.expect_head(&worktree.root, expected.head.as_ref(), cancel)
                        .map_err(|error| error.to_string())?;
                    restore.publish(&path, self, worktree, cancel)?;
                }
                Ok(())
            })();
            if let Err(error) = execute {
                let recovery = recovery.map_or_else(String::new, |path| {
                    format!(" Original copy: {}.", path.display())
                });
                return LocalOutcome::Inspect(format!(
                    "Discard stopped at {name} after completing {position} of {count} paths. {error}{recovery}{recovery_ref}"
                ));
            }
        }
        if let Some(snapshot) = snapshot {
            let index_path = worktree.git_dir.join("index");
            let publish = (|| -> Result<()> {
                let lock = commit::IndexLock::acquire(&index_path, &snapshot.original)?;
                let current = self
                    .status(worktree, cancel)
                    .map_err(|error| error.to_string())?;
                if current.head != expected.head
                    || current.branch != expected.branch
                    || cancel.is_cancelled()
                    || operation(worktree).is_some()
                {
                    return Err("The branch, tip or Git operation state changed.".into());
                }
                let marker = commit::recovery_marker(
                    worktree,
                    "discard",
                    expected.branch.as_deref().unwrap_or(""),
                    expected.head.as_ref(),
                    expected.head.as_ref().map_or("unborn", ObjectId::as_str),
                    &lock.token,
                    Some((index, &snapshot.after)),
                )?;
                lock.publish(&index_path, &snapshot.original, &snapshot.path())?;
                if self.staged_basis(worktree, None, &CancelToken::default())? != snapshot.after {
                    return Err("The published discard index could not be verified. Inspect the recovery record.".into());
                }
                fs::remove_file(marker).map_err(|_| "The staged discard was applied but the recovery record could not be cleared.".into())
            })();
            if let Err(error) = publish {
                return LocalOutcome::Inspect(format!(
                    "Working files were processed. Inspect the staged state. {error}{recovery_ref}"
                ));
            }
        }
        LocalOutcome::Applied(format!(
            "Discarded changes to {} selected entries. Removed working files have original copies in the Git directory.{recovery_ref}",
            paths.len()
        ))
    }

    fn prepare_index_discard(
        &self,
        worktree: &Worktree,
        head: Option<&ObjectId>,
        targets: &[Target<'_>],
        basis: &StagedBasis,
        cancel: &CancelToken,
    ) -> Result<DiscardIndex> {
        let original = commit::read_index(&worktree.git_dir.join("index"))?;
        let temp = tempfile::tempdir_in(&worktree.git_dir)
            .map_err(|_| "Could not prepare a private discard index.")?;
        let private = temp.path().join("index");
        fs::write(
            &private,
            original.as_ref().ok_or("The staged index disappeared.")?,
        )
        .map_err(|_| "Could not copy the staged index.")?;
        if self.staged_basis(worktree, Some(&private), cancel)? != *basis {
            return Err("The staged contents changed after review.".into());
        }
        let command = |args: &[OsString], input| {
            self.local_command(&worktree.root, args, Some(&private), input, cancel)
                .and_then(checked)
        };
        let tree = object(
            &command(&arguments(&["write-tree"]), None)?.stdout,
            worktree,
        )?;
        let mut input = Vec::new();
        if let Some(head) = head {
            for target in targets {
                input.extend_from_slice(target.name.bytes());
                input.push(0);
            }
            command(
                &arguments(&[
                    "--literal-pathspecs",
                    "reset",
                    "--no-refresh",
                    head.as_str(),
                    "--pathspec-from-file=-",
                    "--pathspec-file-nul",
                ]),
                Some(input),
            )?;
        } else {
            let remove = format!("0 {}\t", "0".repeat(tree.as_str().len()));
            for target in targets {
                input.extend_from_slice(remove.as_bytes());
                input.extend_from_slice(target.name.bytes());
                input.push(0);
            }
            command(
                &arguments(&["update-index", "-z", "--index-info"]),
                Some(input),
            )?;
        }
        let projected = object(
            &command(&arguments(&["write-tree"]), None)?.stdout,
            worktree,
        )?;
        let affected = command(
            &arguments(&[
                "diff-tree",
                "--name-only",
                "--no-renames",
                "--ignore-submodules=none",
                "-r",
                "-z",
                tree.as_str(),
                projected.as_str(),
                "--",
            ]),
            None,
        )?;
        if affected
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .any(|path| !targets.iter().any(|target| target.name.bytes() == path))
        {
            return Err("The proposed discard affects staged paths outside the selection.".into());
        }
        let after = self.staged_basis(worktree, Some(&private), cancel)?;
        Ok(DiscardIndex {
            temp,
            original,
            tree,
            after,
        })
    }

    fn archive_index_discard(
        &self,
        worktree: &Worktree,
        snapshot: &DiscardIndex,
        cancel: &CancelToken,
    ) -> Result<String> {
        let reference = format!("refs/desktop-native/discards/{}", snapshot.tree.as_str());
        let existing = self
            .output(
                &worktree.root,
                "discard recovery ref",
                &["show-ref", "--verify", "--hash", &reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !existing.status.success() {
            checked(self.local_command(
                &worktree.root,
                &arguments(&[
                    "update-ref",
                    "--no-deref",
                    &reference,
                    snapshot.tree.as_str(),
                    "",
                ]),
                None,
                None,
                cancel,
            )?)?;
        } else if existing.stdout.strip_suffix(b"\n") != Some(snapshot.tree.as_str().as_bytes()) {
            return Err("The staged recovery ref points to a different object.".into());
        }
        let reference_type = self
            .output(
                &worktree.root,
                "discard recovery ref type",
                &["symbolic-ref", "--quiet", &reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if reference_type.status.code() != Some(1) {
            return Err("The staged recovery ref is symbolic or unavailable.".into());
        }
        Ok(reference)
    }

    fn prepare_restore(
        &self,
        worktree: &Worktree,
        target: &Target<'_>,
        mode: &[u8],
        object: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<(Restore, Vec<PathBuf>)> {
        if !matches!(mode, b"100644" | b"100755" | b"120000") {
            return Err("The selected path is a submodule or has an unsupported Git mode.".into());
        }
        let mut filter_path = OsString::from("--path=");
        filter_path.push(target.relative.as_os_str());
        let args = if mode == b"120000" {
            vec!["cat-file".into(), "blob".into(), object.as_str().into()]
        } else {
            vec![
                "cat-file".into(),
                "--filters".into(),
                filter_path,
                object.as_str().into(),
            ]
        };
        let output = self
            .output_with_args(&worktree.root, "restore file content", args, None, cancel)
            .map_err(|error| error.to_string())?;
        let mut folders = Vec::new();
        let mut parent = target
            .full
            .parent()
            .ok_or("The restore location is unavailable.")?;
        while parent
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            if parent == worktree.root {
                return Err("The working folder is unavailable.".into());
            }
            folders.push(parent.to_owned());
            parent = parent
                .parent()
                .ok_or("The restore location is unavailable.")?;
        }
        if !parent.canonicalize().is_ok_and(|resolved| {
            resolved == parent && resolved.is_dir() && resolved.starts_with(&worktree.root)
        }) {
            return Err("The restore location leaves the working folder or is unavailable.".into());
        }
        let bytes = checked(output)?.stdout;
        if mode == b"120000" {
            let setting = self
                .output(
                    &worktree.root,
                    "symbolic link checkout mode",
                    &["config", "--type=bool", "--get", "core.symlinks"],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if setting.status.code() != Some(1) && !setting.status.success() {
                return Err("Could not determine Git's symbolic link checkout mode.".into());
            }
            if setting.stdout != b"false\n" {
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStringExt;
                    if bytes.is_empty() || bytes.contains(&0) {
                        return Err("The indexed symbolic link target is invalid.".into());
                    }
                    return Ok((Restore::Symlink(OsString::from_vec(bytes)), folders));
                }
                #[cfg(windows)]
                return self
                    .prepare_windows_symlink(worktree, target, object, parent, cancel)
                    .map(|restore| (restore, folders));
                #[cfg(not(any(unix, windows)))]
                return Err(
                    "Native symbolic link restoration is unavailable on this platform.".into(),
                );
            }
        }
        let mut file = tempfile::NamedTempFile::new_in(parent)
            .map_err(|_| "Could not prepare the tracked version in its working folder.")?;
        file.write_all(&bytes)
            .and_then(|()| file.as_file().sync_all())
            .map_err(|_| "Could not save the restored version before discarding.")?;
        #[cfg(unix)]
        if mode == b"100755" {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = file
                .as_file()
                .metadata()
                .map_err(|_| "Could not read restore permissions.")?
                .permissions();
            permissions.set_mode(permissions.mode() | 0o100);
            file.as_file()
                .set_permissions(permissions)
                .map_err(|_| "Could not preserve executable permissions.")?;
        }
        Ok((Restore::File(file), folders))
    }

    #[cfg(windows)]
    fn prepare_windows_symlink(
        &self,
        worktree: &Worktree,
        target: &Target<'_>,
        object: &ObjectId,
        parent: &Path,
        cancel: &CancelToken,
    ) -> Result<Restore> {
        let prepared = tempfile::tempdir_in(parent)
            .map_err(|_| "Could not prepare the symbolic link on the working volume.")?;
        let index = prepared.path().join("index");
        let probe = prepared.path().join("probe");
        fs::create_dir(&probe).map_err(|_| "Could not create a symbolic link probe.")?;
        let command = |args: &[OsString], input| {
            self.local_command(&worktree.root, args, Some(&index), input, cancel)
                .and_then(checked)
        };
        command(&arguments(&["read-tree", "--empty"]), None)?;
        let mut entry = format!("120000 {}\t", object.as_str()).into_bytes();
        entry.extend_from_slice(target.name.bytes());
        entry.push(0);
        command(
            &arguments(&["update-index", "-z", "--index-info"]),
            Some(entry),
        )?;
        let mut path = target.name.bytes().to_vec();
        path.push(0);
        let mut prefix = OsString::from("--prefix=");
        prefix.push(git_index_argument(&probe));
        prefix.push("/");
        let mut args = arguments(&["checkout-index", "-z", "--stdin"]);
        args.push(prefix);
        command(&args, Some(path.clone())).map_err(|error| {
            format!("Git could not prepare a native Windows symbolic link. Verify that the volume and this session permit symbolic links. {error}")
        })?;
        if !probe
            .join(&target.relative)
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_symlink())
        {
            return Err("Git did not create a native symbolic link in the preview. The working paths were preserved.".into());
        }
        Ok(Restore::WindowsSymlink { prepared, path })
    }
}

struct DiscardIndex {
    temp: tempfile::TempDir,
    original: Option<Vec<u8>>,
    tree: ObjectId,
    after: StagedBasis,
}

impl DiscardIndex {
    fn path(&self) -> PathBuf {
        self.temp.path().join("index")
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Existing {
    Regular,
    Symlink,
    Missing,
}

fn discard_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    let path = root.join(relative);
    for parent in path.parent().into_iter().flat_map(Path::ancestors) {
        match parent.canonicalize() {
            Ok(resolved)
                if resolved == parent && resolved.starts_with(root) && resolved.is_dir() =>
            {
                return Ok(path);
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err("A discard path has an unavailable or redirected parent.".into()),
        }
    }
    Err("The working folder is unavailable.".into())
}

fn current_path(path: &Path) -> Result<Existing> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(Existing::Symlink),
        Ok(metadata) if metadata.is_file() => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                const REPARSE_POINT: u32 = 0x400;
                if metadata.file_attributes() & REPARSE_POINT != 0 {
                    return Err("A selected file is a Windows reparse point.".into());
                }
            }
            Ok(Existing::Regular)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Existing::Missing),
        _ => Err("A selected path is a directory or has an unsupported file type.".into()),
    }
}

struct Target<'a> {
    name: &'a GitPath,
    relative: PathBuf,
    full: PathBuf,
    reviewed: Option<usize>,
    current: Existing,
    restore: Option<(Restore, Vec<PathBuf>)>,
}

enum Restore {
    File(tempfile::NamedTempFile),
    #[cfg(unix)]
    Symlink(OsString),
    #[cfg(windows)]
    WindowsSymlink {
        prepared: tempfile::TempDir,
        path: Vec<u8>,
    },
}

impl Restore {
    fn publish(
        self,
        path: &Path,
        _git: &Git,
        _worktree: &Worktree,
        _cancel: &CancelToken,
    ) -> Result<()> {
        let result = match self {
            Self::File(file) => file
                .persist_noclobber(path)
                .map(|_| ())
                .map_err(|error| error.error),
            #[cfg(unix)]
            Self::Symlink(target) => std::os::unix::fs::symlink(target, path),
            #[cfg(windows)]
            Self::WindowsSymlink {
                prepared,
                path: entry,
            } => {
                // Git chooses the link type in its final location and refuses
                // to overwrite an existing destination without --force.
                checked(_git.local_command(
                    &_worktree.root,
                    &arguments(&["checkout-index", "-z", "--stdin"]),
                    Some(&prepared.path().join("index")),
                    Some(entry),
                    _cancel,
                )?)?;
                return path.symlink_metadata()
                    .is_ok_and(|metadata| metadata.is_symlink())
                    .then_some(())
                    .ok_or_else(|| "Git did not restore a native symbolic link. Inspect the restored path and recovery copy.".into());
            }
        };
        result.map_err(|_| {
            "The tracked version could not be restored without replacing an existing file.".into()
        })
    }
}

pub(super) fn save_backup(
    worktree: &Worktree,
    path: &desktop_core::GitPath,
    bytes: &[u8],
) -> Result<tempfile::TempDir> {
    let recovery = tempfile::Builder::new()
        .prefix("desktop-native-discard-")
        .tempdir_in(&worktree.git_dir)
        .map_err(|_| "Could not create a recovery folder.")?;
    File::create_new(recovery.path().join("original"))
        .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
        .map_err(|_| "Could not save the original file.")?;
    File::create_new(recovery.path().join("path"))
        .and_then(|mut file| file.write_all(path.bytes()).and_then(|()| file.sync_all()))
        .map_err(|_| "Could not save the recovery path.")?;
    Ok(recovery)
}
