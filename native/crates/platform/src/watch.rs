use desktop_core::{RepositoryWatch, Worktree};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::{ffi::OsStr, path::Path};

struct NativeRepositoryWatch {
    _watcher: RecommendedWatcher,
}

impl RepositoryWatch for NativeRepositoryWatch {}

pub fn watch_worktree(
    worktree: &Worktree,
    invalidate: Box<dyn Fn() + Send>,
) -> notify::Result<Box<dyn RepositoryWatch>> {
    let target = worktree.clone();
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
        let changed = match result {
            Err(_) => true,
            Ok(event) => {
                event.need_rescan()
                    || (!matches!(event.kind, EventKind::Access(_))
                        && (event.paths.is_empty()
                            || event.paths.iter().any(|path| relevant(&target, path))))
            }
        };
        if changed {
            invalidate();
        }
    })?;
    watcher.watch(&worktree.root, RecursiveMode::Recursive)?;
    // External administrative directories occur with linked worktrees and separate Git dirs.
    if !worktree.common_dir.starts_with(&worktree.root) {
        watcher.watch(&worktree.common_dir, RecursiveMode::Recursive)?;
    }
    if !worktree.git_dir.starts_with(&worktree.root)
        && !worktree.git_dir.starts_with(&worktree.common_dir)
    {
        watcher.watch(&worktree.git_dir, RecursiveMode::Recursive)?;
    }
    // A parent watch can also report a rename or deletion of the worktree itself.
    if let Some(parent) = worktree.root.parent()
        && !parent.starts_with(&worktree.common_dir)
        && !parent.starts_with(&worktree.git_dir)
    {
        let _ = watcher.watch(parent, RecursiveMode::NonRecursive);
    }
    Ok(Box::new(NativeRepositoryWatch { _watcher: watcher }))
}

fn relevant(target: &Worktree, path: &Path) -> bool {
    for directory in [&target.git_dir, &target.common_dir] {
        if let Ok(relative) = path.strip_prefix(directory) {
            return metadata_relevant(relative);
        }
    }
    path.strip_prefix(&target.root).is_ok_and(|relative| {
        relative
            .components()
            .next()
            .is_none_or(|part| part.as_os_str() != ".git")
            || relative == Path::new(".git")
    })
}

fn metadata_relevant(path: &Path) -> bool {
    if path.extension() == Some(OsStr::new("lock")) {
        return false;
    }
    if path == Path::new("info/exclude") || path == Path::new("info/grafts") {
        return true;
    }
    path.iter().next().is_none_or(|component| {
        [
            "HEAD",
            "index",
            "refs",
            "packed-refs",
            "reftable",
            "config",
            "config.worktree",
            "shallow",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-apply",
            "rebase-merge",
            "gitdir",
            "commondir",
        ]
        .contains(&component.to_str().unwrap_or_default())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use desktop_core::ObjectFormat;
    use std::path::PathBuf;

    #[test]
    fn linked_worktree_events_include_shared_refs_and_exclude_object_churn() {
        let root = PathBuf::from("linked");
        let common_dir = PathBuf::from("main/.git");
        let git_dir = common_dir.join("worktrees/linked");
        let worktree = Worktree {
            root: root.clone(),
            common_dir: common_dir.clone(),
            git_dir: git_dir.clone(),
            object_format: ObjectFormat::Sha1,
            shallow: false,
        };
        assert!(relevant(&worktree, &root.join("new.txt")));
        assert!(relevant(&worktree, &root));
        assert!(relevant(&worktree, &git_dir.join("index")));
        assert!(relevant(&worktree, &common_dir.join("refs/heads/main")));
        assert!(!relevant(
            &worktree,
            &common_dir.join("refs/heads/main.lock")
        ));
        assert!(!relevant(
            &worktree,
            &common_dir.join("objects/pack/temporary")
        ));
        assert!(!relevant(
            &worktree,
            &common_dir.join("worktrees/other/index")
        ));
    }

    #[test]
    fn linked_subscription_receives_external_shared_ref_deletion() -> anyhow::Result<()> {
        use std::{fs, sync::mpsc, time::Duration};

        let scratch = tempfile::tempdir()?;
        let root = scratch.path().join("linked");
        let common_dir = scratch.path().join("main/.git");
        let git_dir = common_dir.join("worktrees/linked");
        let refs = common_dir.join("refs/heads");
        fs::create_dir_all(&root)?;
        fs::create_dir_all(&git_dir)?;
        fs::create_dir_all(&refs)?;
        let branch = refs.join("shared");
        fs::write(&branch, b"fixture")?;
        let worktree = Worktree {
            root: root.canonicalize()?,
            common_dir: common_dir.canonicalize()?,
            git_dir: git_dir.canonicalize()?,
            object_format: ObjectFormat::Sha1,
            shallow: false,
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let _watch = watch_worktree(
            &worktree,
            Box::new(move || {
                let _ = tx.try_send(());
            }),
        )?;
        fs::remove_file(&branch)?;
        rx.recv_timeout(Duration::from_secs(5))?;
        Ok(())
    }
}
