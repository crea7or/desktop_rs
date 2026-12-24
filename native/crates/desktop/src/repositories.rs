use desktop_core::{
    AssistedSources, BranchComparison, CancelToken, Change, Commit, CommitReceipt, ComparisonRange,
    ComparisonSide, CreateRepository, HistoryCursor, HistoryPage, HistoryReadError, LocalAction,
    LocalOutcome, LocalRequest, LocalWrites, Registration, RegistrationLocation, RemoteOperations,
    RepositoryId, RepositoryReads, RepositoryWatch, SessionOutcome, SessionService, Snapshot,
    SyncKind, SyncPreferences, SyncReview, Worktree,
};
use desktop_git::{Error, Git};
use desktop_storage::Store;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, RwLock, TryLockError, Weak},
    thread,
    time::Duration,
};

#[cfg(test)]
mod tests;

pub struct GitRepositories {
    pub git: Git,
    pub store: Arc<Mutex<Store>>,
    pub ownership: Ownership,
    /// Where the branch graphs' commits are kept between runs.
    pub graphs: Option<desktop_storage::GraphFiles>,
}

#[derive(Default)]
pub struct Ownership(Mutex<HashMap<[u8; 16], Weak<RwLock<()>>>>);

impl Ownership {
    fn group(&self, identity: [u8; 16]) -> Result<Arc<RwLock<()>>, Error> {
        let mut groups = self.0.lock().map_err(|_| Error::Unavailable)?;
        groups.retain(|_, group| group.strong_count() != 0);
        if let Some(group) = groups.get(&identity).and_then(Weak::upgrade) {
            return Ok(group);
        }
        let group = Arc::new(RwLock::new(()));
        groups.insert(identity, Arc::downgrade(&group));
        Ok(group)
    }
}

impl GitRepositories {
    fn reconcile_assisted_on_open(
        &self,
        registration: &Registration,
        inspected: &Worktree,
        cancel: &CancelToken,
    ) -> Result<bool, Error> {
        if !self.git.has_assisted_recovery(inspected) {
            return Ok(false);
        }
        let identity = Self::identities(inspected)?;
        let group = self.ownership.group(identity.1)?;
        let Ok(_writer) = group.try_write() else {
            return Ok(false);
        };
        let current = self.known_worktree(registration, cancel)?;
        if &current != inspected || Self::identities(&current)? != identity {
            return Err(Error::RegistrationChanged);
        }
        Ok(self
            .git
            .reconcile_assisted_cleanup(&current, cancel)
            .is_ok())
    }

    fn push_committed(
        &self,
        registration: &Registration,
        receipt: &CommitReceipt,
        before: Result<SyncReview, String>,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome, String> {
        if self
            .store
            .lock()
            .map_err(|_| "The profile reader is unavailable.")?
            .preferences()
            .map_err(|_| "Could not verify the practice repository assignment.")?
            .github_tutorial
            .is_some_and(|tutorial| {
                tutorial.worktree == registration.id && tutorial.completed_pull.is_none()
            })
        {
            return Err(
                "Review the practice branch push to publish with the assigned GitHub account."
                    .into(),
            );
        }
        let before = before?;
        cancel.report_transfer(desktop_core::TransferStage::Publishing, 0);
        let request = self.read_worktree_with_wait(registration, cancel, false, |worktree| {
            let prepare = || -> Result<LocalRequest, String> {
                if !self.sync_preferences(registration)?.push_after_commit {
                    return Err("Push after commit was turned off.".into());
                }
                let expected = self.git.status(&worktree, cancel).map_err(|err| err.to_string())?;
                if expected.head.as_ref() != Some(&receipt.tip)
                    || expected.branch.as_ref() != Some(&receipt.branch)
                {
                    return Err("The branch or its tip changed. Review the repository and use Push.".into());
                }
                let review = self.git.review_sync(&worktree, SyncKind::Push, Some(&before.remote), &expected, cancel)?;
                let same_branch = match (&before.branch, &review.branch) {
                    (Some(old), Some(new)) => !old.publish && !new.publish && old.remote_ref == new.remote_ref,
                    _ => false,
                };
                if !same_branch || review.peer != before.peer {
                    return Err("The push route or upstream changed. Review the repository and use Push.".into());
                }
                if self.git.has_unpushed_tags(&worktree, &review, cancel)? {
                    return Err("There are local tags missing from the remote or pointing to different objects. Review tags before pushing.".into());
                }
                Ok(LocalRequest { expected, action: LocalAction::Synchronize(review) })
            };
            Ok::<_, Error>(prepare())
        }).map_err(|error| error.to_string())??;
        Ok(self.mutate_local(registration, request, cancel))
    }

    fn with_destination<T>(
        &self,
        requested: &Path,
        write: impl FnOnce(&Path) -> Result<T, desktop_core::ServiceError>,
    ) -> Result<T, desktop_core::ServiceError> {
        let parent = requested
            .parent()
            .filter(|_| requested.is_absolute())
            .ok_or("Choose an absolute folder path inside an existing directory.")?;
        let name = requested
            .file_name()
            .ok_or("Enter a name for the new repository folder.")?;
        let resolved = parent
            .canonicalize()
            .map_err(|_| "The parent directory is unavailable.")?;
        let identity = desktop_platform::directory_identity(&resolved)
            .map_err(|_| "The parent directory could not be verified.")?;
        let owner = self
            .ownership
            .group(identity)
            .map_err(desktop_core::ServiceError::from)?;
        let _destination = owner.try_write().map_err(|_| {
            desktop_core::ServiceError::new(
                desktop_core::ServiceErrorKind::Busy,
                "The destination is being used by another action.",
            )
        })?;
        if parent.canonicalize().ok().as_ref() != Some(&resolved)
            || desktop_platform::directory_identity(&resolved).ok() != Some(identity)
        {
            return Err("The destination directory moved. Choose the location again.".into());
        }
        write(&resolved.join(name))
    }

    fn read_worktree<T, E: From<Error>>(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
        read: impl FnOnce(Worktree) -> Result<T, E>,
    ) -> Result<T, E> {
        self.read_worktree_with_wait(registration, cancel, true, read)
    }

    fn read_worktree_with_wait<T, E: From<Error>>(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
        wait: bool,
        read: impl FnOnce(Worktree) -> Result<T, E>,
    ) -> Result<T, E> {
        // All linked working trees use the same common-directory lease. A located registration
        // names it, so its worktree is discovered once, under the lease, where no writer can
        // move it. An older registration is discovered first to learn the lease.
        let (lease, found) = if let Some(location) = &registration.location {
            (location.common_identity, None)
        } else {
            let worktree = self.known_worktree(registration, cancel)?;
            let identity = Self::identities(&worktree)?;
            (identity.1, Some((worktree, identity)))
        };
        let group = self.ownership.group(lease)?;
        let _reader = loop {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled.into());
            }
            match group.try_read() {
                Ok(reader) => break reader,
                Err(TryLockError::WouldBlock) if wait => thread::sleep(Duration::from_millis(20)),
                Err(TryLockError::WouldBlock) => return Err(Error::Busy.into()),
                Err(TryLockError::Poisoned(_)) => return Err(Error::Unavailable.into()),
            }
        };
        // Checks the registration's identities, which hold the lease's.
        let current = self.known_worktree(registration, cancel)?;
        if let Some((worktree, identity)) = found
            && (current != worktree || Self::identities(&current)? != identity)
        {
            return Err(Error::RegistrationChanged.into());
        }
        read(current)
    }

    fn identities(worktree: &Worktree) -> Result<([u8; 16], [u8; 16]), Error> {
        let git_identity = desktop_platform::directory_identity(&worktree.git_dir)
            .map_err(|_| Error::Unavailable)?;
        let common_identity = if worktree.common_dir == worktree.git_dir {
            git_identity
        } else {
            desktop_platform::directory_identity(&worktree.common_dir)
                .map_err(|_| Error::Unavailable)?
        };
        Ok((git_identity, common_identity))
    }

    fn location(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<RegistrationLocation, Error> {
        let (git_identity, common_identity) = Self::identities(worktree)?;
        let main_path = self.git.main_worktree(worktree, cancel)?;
        Ok(RegistrationLocation {
            git_identity,
            common_identity,
            main_path,
        })
    }

    fn saved_main(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Option<(Worktree, [u8; 16])> {
        let saved = registration.location.as_ref();
        if let Some(location) = saved
            && let Some(path) = &location.main_path
            && let Ok(worktree) = self.git.discover(path, cancel)
        {
            return Some((worktree, location.common_identity));
        }
        let git_dir = registration.git_dir.as_ref()?;
        if let Some(location) = saved
            && desktop_platform::directory_identity(git_dir).ok()? != location.git_identity
        {
            return None;
        }
        let (path, common) = self.git.linked_main_from_git_dir(git_dir, cancel).ok()??;
        let identity = desktop_platform::directory_identity(&common).ok()?;
        if saved.is_some_and(|location| location.common_identity != identity) {
            return None;
        }
        let main = self.git.discover(&path, cancel).ok()?;
        Some((main, identity))
    }

    fn known_worktree(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<Worktree, Error> {
        let worktree = self.git.discover(&registration.path, cancel)?;
        if worktree.root != registration.path
            || registration
                .git_dir
                .as_ref()
                .is_some_and(|git_dir| *git_dir != worktree.git_dir)
        {
            return Err(Error::RegistrationChanged);
        }
        if let Some(location) = &registration.location {
            let (git, common) = Self::identities(&worktree)?;
            if git != location.git_identity || common != location.common_identity {
                return Err(Error::RegistrationChanged);
            }
        }
        Ok(worktree)
    }
}

fn history_error(error: Error) -> HistoryReadError {
    match error {
        Error::ChangedWhileReading | Error::StaleHistoryCursor | Error::ComparisonChanged => {
            HistoryReadError::Stale
        }
        _ => HistoryReadError::Failed(error.to_string()),
    }
}

impl SessionService for GitRepositories {
    fn load(
        &self,
        _: RepositoryId,
        registration: Option<&Registration>,
        cancel: CancelToken,
    ) -> SessionOutcome {
        let Some(registration) = registration else {
            return SessionOutcome::Missing;
        };
        let inspect = || {
            self.read_worktree(registration, &cancel, |worktree| {
                self.git.inspect(worktree, &cancel)
            })
        };
        let initial = inspect();
        let current = match initial {
            Ok(inspection)
                if inspection.operation.as_ref().is_some_and(|operation| {
                    operation.kind == desktop_core::OperationKind::IndexRecovery
                }) && self
                    .reconcile_assisted_on_open(registration, &inspection.worktree, &cancel)
                    .unwrap_or(false) =>
            {
                inspect()
            }
            initial => initial,
        };
        match current {
            Ok(inspection) => SessionOutcome::Ready(Snapshot {
                rows: inspection.status.changes.len(),
                inspection: Some(Arc::new(inspection)),
            }),
            Err(Error::Missing | Error::NotRepository | Error::RegistrationChanged) => {
                SessionOutcome::Missing
            }
            Err(Error::Cancelled) => SessionOutcome::Cancelled,
            Err(error) => SessionOutcome::Failed(error.to_string()),
        }
    }
}

/// A failure with no kind to keep (storage, the file system): its message.
fn failed(error: impl std::fmt::Display) -> desktop_core::ServiceError {
    error.to_string().into()
}

impl RepositoryReads for GitRepositories {
    fn summary(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RepositorySummary, desktop_core::ServiceError> {
        // The list never waits behind a repository that another operation holds.
        self.read_worktree_with_wait(registration, cancel, false, |worktree| {
            let status = self.git.status(&worktree, cancel)?;
            let inventory = self.git.remote_inventory(&worktree, cancel)?;
            let remote = inventory
                .remotes
                .iter()
                .find(|remote| remote.name == "origin")
                .or(match inventory.remotes.as_slice() {
                    [only] => Some(only),
                    _ => None,
                });
            Ok::<_, Error>(desktop_core::RepositorySummary {
                origin: remote.and_then(|remote| remote.fetch_urls.first().cloned()),
                divergence: status.divergence,
                changed: !status.changes.is_empty(),
            })
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn worktrees(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::WorktreeEntry>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.list_worktrees(&worktree, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn global_identity(
        &self,
        cancel: &CancelToken,
    ) -> Result<(String, String), desktop_core::ServiceError> {
        Ok(self.git.global_identity(cancel)?)
    }

    fn commit_identity(
        &self,
        registration: &Registration,
    ) -> Result<desktop_core::CommitIdentity, desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The native profile is unavailable.".to_owned())?
            .commit_identity(registration)
            .map_err(failed)
    }

    fn recovery_review(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RecoveryReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.recovery_review(&worktree, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn stash_files(
        &self,
        registration: &Registration,
        stash: &desktop_core::ObjectId,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::StashFile>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.stash_files(&worktree, stash, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn ignore_file(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<Option<String>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.ignore_file(&worktree))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn local_path(
        &self,
        registration: &Registration,
        path: Option<&desktop_core::GitPath>,
        cancel: &CancelToken,
    ) -> Result<std::path::PathBuf, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.local_path(&worktree, path))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn diff(
        &self,
        registration: &Registration,
        query: &desktop_core::DiffQuery,
        expanded_limit: bool,
        cancel: &CancelToken,
    ) -> Result<desktop_core::DiffReview, desktop_core::DiffError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.diff_review_with_limit(
                &worktree,
                query,
                expanded_limit,
                cancel,
            ))
        })
        .map_err(|error| desktop_core::DiffError::Unavailable(error.to_string()))?
    }

    fn open(
        &self,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Registration, desktop_core::ServiceError> {
        let worktree = self
            .git
            .discover(path, cancel)
            .map_err(desktop_core::ServiceError::from)?;
        let location = self
            .location(&worktree, cancel)
            .map_err(desktop_core::ServiceError::from)?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        self.store
            .lock()
            .map_err(|_| "The profile writer is unavailable.".to_owned())?
            .register_worktree(&worktree, location)
            .map_err(failed)
    }

    fn locate(
        &self,
        registration: &Registration,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Registration, desktop_core::ServiceError> {
        let worktree = self
            .git
            .discover(path, cancel)
            .map_err(desktop_core::ServiceError::from)?;
        let location = self
            .location(&worktree, cancel)
            .map_err(desktop_core::ServiceError::from)?;
        let store = self
            .store
            .lock()
            .map_err(|_| "The profile writer is unavailable.".to_owned())?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        store
            .relocate(registration, &worktree, location)
            .map_err(failed)
    }

    fn forget(&self, registration: &Registration) -> Result<(), desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The profile writer is unavailable.".to_owned())?
            .forget(registration)
            .map_err(failed)?;
        if let (Some(graphs), Some(location)) = (&self.graphs, &registration.location) {
            graphs.remove(&location.common_identity);
        }
        Ok(())
    }

    fn set_alias(
        &self,
        registration: &Registration,
        alias: Option<String>,
    ) -> Result<Registration, desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The profile writer is unavailable.".to_owned())?
            .set_alias(registration, alias)
            .map_err(failed)
    }

    fn open_main(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<Registration, desktop_core::ServiceError> {
        let Some((worktree, expected)) = self.saved_main(registration, cancel) else {
            return Err(
                "The main worktree location is unavailable. Use Open Folder to choose it.".into(),
            );
        };
        let location = self
            .location(&worktree, cancel)
            .map_err(desktop_core::ServiceError::from)?;
        if worktree.root == registration.path
            || worktree.git_dir != worktree.common_dir
            || location.common_identity != expected
        {
            return Err("The saved main worktree points to a different repository.".into());
        }
        let store = self
            .store
            .lock()
            .map_err(|_| "The profile writer is unavailable.".to_owned())?;
        if cancel.is_cancelled() {
            return Err(Error::Cancelled.into());
        }
        store.register_worktree(&worktree, location).map_err(failed)
    }

    fn changed_paths(
        &self,
        registration: &Registration,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<Vec<Change>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git
                .changed_paths_for_commits(&worktree, commits, cancel)
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn changed_paths_and_lines(
        &self,
        registration: &Registration,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<desktop_core::ChangedPaths, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git
                .changed_paths_and_lines(&worktree, commits, cancel)
                .map(|(changes, lines)| (changes, Some(lines)))
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn watch(
        &self,
        worktree: &Worktree,
        invalidate: Box<dyn Fn() + Send>,
    ) -> Result<Box<dyn RepositoryWatch>, desktop_core::ServiceError> {
        desktop_platform::watch_worktree(worktree, invalidate).map_err(|_| {
            "Folder monitoring is unavailable. You can refresh the repository with F5.".into()
        })
    }

    fn history_page(
        &self,
        registration: &Registration,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.history_page(&worktree, cursor, cancel)
        })
        .map_err(history_error)
    }

    fn compare(
        &self,
        registration: &Registration,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<BranchComparison, HistoryReadError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.compare(&worktree, range, cancel)
        })
        .map_err(history_error)
    }

    fn comparison_page(
        &self,
        registration: &Registration,
        range: &ComparisonRange,
        side: ComparisonSide,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git
                .comparison_page(&worktree, range, side, cursor, cancel)
        })
        .map_err(history_error)
    }
}

impl desktop_core::HistoryGraph for GitRepositories {
    fn graph_tips(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<desktop_core::GraphTips, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.graph_tips(&worktree, cancel)
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn stream_graph(
        &self,
        registration: &Registration,
        from: &[desktop_core::ObjectId],
        without: &[desktop_core::ObjectId],
        cancel: &CancelToken,
        part: &mut (dyn FnMut(desktop_core::GraphPart) -> bool + Send),
    ) -> Result<(), desktop_core::ServiceError> {
        // Named commits never change, so the read needs no lease: a long one must not keep the
        // user from committing or switching branches.
        let worktree = self.read_worktree(registration, cancel, Ok::<_, Error>)?;
        self.git
            .stream_graph(&worktree, from, without, cancel, part)
            .map_err(desktop_core::ServiceError::from)
    }

    fn graph_commits(
        &self,
        registration: &Registration,
        ids: &[desktop_core::ObjectId],
        cancel: &CancelToken,
    ) -> Result<Vec<Commit>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.graph_commits(&worktree, ids, cancel)
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn load_graph(&self, registration: &Registration) -> Option<Vec<u8>> {
        self.graphs
            .as_ref()?
            .load(&registration.location.as_ref()?.common_identity)
    }

    fn save_graph(&self, registration: &Registration, bytes: &[u8]) {
        if let (Some(graphs), Some(location)) = (&self.graphs, &registration.location)
            && let Err(error) = graphs.save(&location.common_identity, bytes)
        {
            eprintln!("The branch graph could not be cached: {error}");
        }
    }
}

impl LocalWrites for GitRepositories {
    fn set_global_identity(
        &self,
        name: &str,
        email: &str,
        cancel: &CancelToken,
    ) -> Result<(), desktop_core::ServiceError> {
        self.git
            .set_global_identity(name, email, cancel)
            .map_err(failed)
    }

    fn review_reset(
        &self,
        registration: &Registration,
        target: &desktop_core::ObjectId,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ResetReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.review_reset(&worktree, target, expected, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_squash_merge(
        &self,
        registration: &Registration,
        source: &desktop_core::Reference,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::MergeReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_squash_merge(&worktree, source, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn edit_worktree(
        &self,
        registration: &Registration,
        entry: &desktop_core::WorktreeEntry,
        edit: desktop_core::WorktreeEdit,
        cancel: &CancelToken,
    ) -> Result<desktop_core::WorktreeEditResult, desktop_core::ServiceError> {
        use desktop_core::{WorktreeEdit, WorktreeEditResult};
        let run = |edit| {
            let initial = self
                .known_worktree(registration, cancel)
                .map_err(desktop_core::ServiceError::from)?;
            let identity = Self::identities(&initial).map_err(desktop_core::ServiceError::from)?;
            let owner = self
                .ownership
                .group(identity.1)
                .map_err(desktop_core::ServiceError::from)?;
            let _writer = owner.try_write().map_err(
                |_| "The repository is busy. Try again when the current operation finishes.",
            )?;
            let current = self
                .known_worktree(registration, cancel)
                .map_err(desktop_core::ServiceError::from)?;
            if current != initial
                || Self::identities(&current).map_err(desktop_core::ServiceError::from)? != identity
            {
                return Err("The open worktree moved. Review the linked checkout again.".into());
            }
            let linked = self.git.editable_worktree(&current, entry, cancel)?;
            let linked_identity =
                Self::identities(&linked).map_err(desktop_core::ServiceError::from)?;
            let saved = self
                .store
                .lock()
                .map_err(|_| "The native profile is unavailable.")?
                .registrations()
                .map_err(failed)?
                .into_iter()
                .find(|saved| {
                    saved.path == linked.root
                        && saved.git_dir.as_ref() == Some(&linked.git_dir)
                        && saved
                            .location
                            .as_ref()
                            .is_some_and(|location| location.git_identity == linked_identity.0)
                });
            let result = self
                .git
                .edit_linked_worktree(&current, entry, &edit, cancel)?;
            match result {
                Some(moved) => {
                    let moved = if let Some(saved) = saved {
                        let location = self.location(&moved, &CancelToken::default())
                            .map_err(|_| "The worktree moved, but its saved location could not be verified. Use Locate repository.")?;
                        Some(self.store.lock().map_err(|_| "The worktree moved. Use Locate repository to update its saved path.")?
                            .relocate(&saved, &moved, location)
                            .map_err(|_| "The worktree moved, but the profile could not update its saved path. Use Locate repository.")?)
                    } else {
                        None
                    };
                    Ok(WorktreeEditResult::Moved(moved))
                }
                None => {
                    if let Some(saved) = &saved {
                        self.store.lock().map_err(|_| "The worktree was removed. Use Forget repository to clear the saved entry.")?
                            .forget(saved).map_err(|_| "The worktree was removed, but the saved entry could not be cleared. Use Forget repository.")?;
                    }
                    Ok(WorktreeEditResult::Removed(saved.map(|saved| saved.id)))
                }
            }
        };
        match edit {
            WorktreeEdit::Move(path) => {
                self.with_destination(&path, |target| run(WorktreeEdit::Move(target.to_owned())))
            }
            WorktreeEdit::Remove => run(WorktreeEdit::Remove),
        }
    }

    fn review_history_edit(
        &self,
        registration: &Registration,
        edit: &desktop_core::HistoryEdit,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ReplayReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_history_edit(&worktree, edit, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_cherry_pick_destination(
        &self,
        registration: &Registration,
        destination: &desktop_core::CherryPickDestination,
        commits: &[desktop_core::ObjectId],
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ReplayReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.review_cherry_pick_destination(
                &worktree,
                destination,
                commits,
                expected,
                cancel,
            ))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_rebase(
        &self,
        registration: &Registration,
        source: &desktop_core::Reference,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ReplayReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.review_rebase(&worktree, source, expected, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn create_worktree(
        &self,
        registration: &Registration,
        request: desktop_core::CreateWorktree,
        cancel: &CancelToken,
    ) -> Result<std::path::PathBuf, desktop_core::ServiceError> {
        self.with_destination(&request.path, |target| {
            let initial = self
                .known_worktree(registration, cancel)
                .map_err(desktop_core::ServiceError::from)?;
            let identity = Self::identities(&initial).map_err(desktop_core::ServiceError::from)?;
            let owner = self
                .ownership
                .group(identity.1)
                .map_err(desktop_core::ServiceError::from)?;
            let _writer = owner.try_write().map_err(
                |_| "The repository is busy. Try again after the current operation finishes.",
            )?;
            let current = self
                .known_worktree(registration, cancel)
                .map_err(desktop_core::ServiceError::from)?;
            if current != initial
                || Self::identities(&current).map_err(desktop_core::ServiceError::from)? != identity
            {
                return Err("The worktree moved. Review the destination again.".into());
            }
            self.git.add_linked_worktree(
                &current,
                target,
                &request.branch,
                &request.base,
                cancel,
            )?;
            Ok(target.to_path_buf())
        })
    }

    fn review_replay(
        &self,
        registration: &Registration,
        kind: desktop_core::ReplayKind,
        commits: &[desktop_core::ObjectId],
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::ReplayReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_replay(&worktree, kind, commits, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_merge(
        &self,
        registration: &Registration,
        source: &desktop_core::Reference,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::MergeReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.review_merge(&worktree, source, expected, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_operation_step(
        &self,
        registration: &Registration,
        step: &desktop_core::OperationStep,
        operation: &desktop_core::OperationDetails,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::OperationStepReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_operation_step(&worktree, step, operation, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn capture_index(
        &self,
        registration: &Registration,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::StagedBasis, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.capture_index(&worktree, expected, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn save_ignore_file(
        &self,
        registration: &Registration,
        original: Option<&str>,
        text: &str,
        cancel: &CancelToken,
    ) -> Result<(), desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.save_ignore_file(&worktree, original, text, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn commit_attribution(
        &self,
        registration: &Registration,
        expected: &desktop_core::Status,
        amend: bool,
        cancel: &CancelToken,
    ) -> Result<desktop_core::CommitAttribution, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            let mode = self
                .store
                .lock()
                .map_err(|_| Error::Unavailable)?
                .commit_identity(registration)
                .map_err(|_| Error::RegistrationChanged)?;
            Ok::<_, Error>(
                self.git
                    .commit_attribution(&worktree, expected, amend, &mode, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn launch_tool(
        &self,
        registration: &Registration,
        tool: desktop_core::ToolLaunch,
        cancel: &CancelToken,
    ) -> Result<(), desktop_core::ServiceError> {
        if let desktop_core::ToolLaunch::Copilot(executable) = &tool {
            let path = self
                .read_worktree(registration, cancel, |worktree| {
                    Ok::<_, Error>(worktree.root)
                })
                .map_err(desktop_core::ServiceError::from)?;
            return desktop_platform::launch_copilot_app(executable.as_deref(), &path, cancel)
                .map_err(failed);
        }
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(match tool {
                desktop_core::ToolLaunch::Terminal(tool) => {
                    desktop_platform::launch_terminal(tool.as_ref(), &worktree.root).map_err(failed)
                }
                desktop_core::ToolLaunch::Editor { tool, file } => self
                    .git
                    .local_path(&worktree, file.as_ref())
                    .map_err(desktop_core::ServiceError::from)
                    .and_then(|target| {
                        desktop_platform::launch_editor(&tool, &worktree.root, &target)
                            .map_err(failed)
                    }),
                desktop_core::ToolLaunch::Copilot(_) => unreachable!(),
            })
        })
        .map_err(desktop_core::ServiceError::from)?
    }

    fn capture_commit(
        &self,
        registration: &Registration,
        status: &desktop_core::Status,
        paths: &[Change],
        cancel: &CancelToken,
    ) -> Result<desktop_core::CommitBasis, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.capture_commit(&worktree, status, paths, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn create_local(
        &self,
        request: CreateRepository,
        cancel: &CancelToken,
    ) -> Result<(Registration, Option<String>), desktop_core::ServiceError> {
        self.with_destination(&request.path, |target| {
            let remaining = self.git.create_repository(target, &request, cancel)?;
            self.open(target, cancel).map(|registration| (registration, remaining)).map_err(|error| desktop_core::ServiceError::new(error.kind, format!("Git initialized the folder, but registration failed. Open the folder to retry registration. {error}")))
        })
    }

    fn mutate_local(
        &self,
        registration: &Registration,
        request: LocalRequest,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let assisted = matches!(request.action, LocalAction::ApplyAssisted(_));
        let mut publication = None;
        let mut write = || -> Result<LocalOutcome, Error> {
            let initial = self.known_worktree(registration, cancel)?;
            let identity = Self::identities(&initial)?;
            let recursive = matches!(&request.action,
                LocalAction::Synchronize(review) if review.kind == SyncKind::Pull)
                || matches!(
                    request.action,
                    LocalAction::ResumeRecursivePull(_) | LocalAction::ApplyPullRebase { .. }
                );
            let mut leased = vec![(initial.clone(), identity)];
            if recursive {
                let nested = match self.git.initialized_submodules(&initial, cancel) {
                    Ok(nested) => nested,
                    Err(error) => return Ok(LocalOutcome::Refused(error)),
                };
                for child in nested {
                    let id = Self::identities(&child)?;
                    leased.push((child, id));
                }
            }
            let mut ids: Vec<_> = leased.iter().map(|(_, id)| id.1).collect();
            ids.sort_unstable();
            ids.dedup();
            let groups = ids
                .into_iter()
                .map(|id| self.ownership.group(id))
                .collect::<Result<Vec<_>, _>>()?;
            let mut writers = Vec::with_capacity(groups.len());
            for group in &groups {
                match group.try_write() {
                    Ok(writer) => writers.push(writer),
                    Err(TryLockError::WouldBlock) => return Ok(LocalOutcome::Refused("The repository or a submodule is busy. Wait for the current operation and try again.".into())),
                    Err(TryLockError::Poisoned(_)) => return Err(Error::Unavailable),
                }
            }
            let current = self.known_worktree(registration, cancel)?;
            if current != initial || Self::identities(&current)? != identity {
                return Err(Error::RegistrationChanged);
            }
            let review_push = || {
                if request.expected.upstream.is_none() {
                    Err("Set an upstream or use Publish branch.".into())
                } else {
                    self.git
                        .review_sync(&current, SyncKind::Push, None, &request.expected, cancel)
                }
            };
            match &request.action {
                desktop_core::LocalAction::SetCommitIdentity(mode) => {
                    if cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let store = self.store.lock().map_err(|_| Error::Unavailable)?;
                    return Ok(match store.set_commit_identity(registration, mode) {
                        Ok(()) => LocalOutcome::Applied(
                            "Commit identity preference saved for this worktree.".into(),
                        ),
                        Err(error) => LocalOutcome::Refused(error.to_string()),
                    });
                }
                LocalAction::SetSyncPreferences(value) => {
                    if cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let store = self.store.lock().map_err(|_| Error::Unavailable)?;
                    return Ok(match store.set_sync_preferences(registration, *value) {
                        Ok(()) => {
                            LocalOutcome::Applied("Synchronization preferences saved.".into())
                        }
                        Err(error) => LocalOutcome::Refused(error.to_string()),
                    });
                }
                LocalAction::ApplyAssisted(batch) => {
                    let mode = self
                        .commit_identity(registration)
                        .map_err(|_| Error::Unavailable)?;
                    if batch.attribution.identity != mode {
                        return Ok(LocalOutcome::Refused(
                            "The repository's commit identity changed. Request a new proposal."
                                .into(),
                        ));
                    }
                    if self
                        .sync_preferences(registration)
                        .is_ok_and(|prefs| prefs.push_after_commit)
                    {
                        let route = review_push();
                        let (outcome, receipt) = self.git.apply_assisted_with_receipt(
                            &current,
                            &request.expected,
                            batch,
                            cancel,
                        );
                        publication = receipt.map(|receipt| (receipt, route));
                        return Ok(outcome);
                    }
                }
                desktop_core::LocalAction::Commit(intent) => {
                    let mode = self
                        .store
                        .lock()
                        .map_err(|_| Error::Unavailable)?
                        .commit_identity(registration)
                        .map_err(|_| Error::RegistrationChanged)?;
                    if intent.attribution.as_ref().map(|review| &review.identity) != Some(&mode) {
                        return Ok(LocalOutcome::Refused(
                            "The repository's commit identity changed. Review the commit again."
                                .into(),
                        ));
                    }
                    let auto = !intent.amend
                        && self
                            .sync_preferences(registration)
                            .is_ok_and(|prefs| prefs.push_after_commit);
                    if auto {
                        let route = review_push();
                        let (outcome, receipt) = self.git.commit_with_receipt(
                            &current,
                            &request.expected,
                            intent,
                            cancel,
                        );
                        if let Some(receipt) = receipt {
                            publication = Some((receipt, route));
                        }
                        return Ok(outcome);
                    }
                }
                _ => {}
            }
            Ok(
                if matches!(
                    request.action,
                    desktop_core::LocalAction::DiscardFiles { .. }
                ) {
                    self.git.discard_files(
                        &current,
                        &request,
                        cancel,
                        desktop_platform::recycle_file,
                    )
                } else {
                    self.git.mutate_with_nested_leases(
                        &current,
                        &request,
                        &|worktree| {
                            let (_, expected) =
                                leased.iter().find(|(known, _)| known == worktree)?;
                            (Self::identities(worktree).ok()? == *expected).then_some(expected.1)
                        },
                        cancel,
                    )
                },
            )
        };
        let outcome = write().unwrap_or_else(|error| LocalOutcome::Refused(error.to_string()));
        let (local, receipt, route) = match (outcome, publication) {
            (LocalOutcome::Applied(local), Some((receipt, route))) => (local, receipt, route),
            (outcome, _) => return outcome,
        };
        let detail = match self.push_committed(registration, &receipt, route, cancel) {
            Ok(LocalOutcome::Applied(message)) => message,
            Ok(LocalOutcome::Inspect(message)) => {
                if assisted {
                    format!(
                        "Automatic push needs inspection. {message} Review the remote before using Push again."
                    )
                } else {
                    format!("Automatic push needs inspection. {message}")
                }
            }
            Ok(LocalOutcome::Refused(message)) | Err(message) if cancel.is_cancelled() => {
                if assisted {
                    format!("Automatic push cancelled. {message} Use Push to retry.")
                } else {
                    format!("Automatic push cancelled. {message}")
                }
            }
            Ok(LocalOutcome::Refused(message)) | Err(message) => {
                if assisted {
                    format!(
                        "Automatic push did not complete. {message} Use the repository toolbar to publish the local commits."
                    )
                } else {
                    format!("Automatic push skipped. {message}")
                }
            }
            Ok(LocalOutcome::PushRejected { policy, .. }) => {
                return LocalOutcome::PushRejected {
                    policy,
                    committed: Some(local),
                };
            }
            Ok(LocalOutcome::Undone { .. } | LocalOutcome::ReviewPullRebase(_)) => {
                "Automatic push returned an unexpected outcome. Inspect the remote.".into()
            }
        };
        LocalOutcome::Applied(format!("{local} {detail}"))
    }
}

impl RemoteOperations for GitRepositories {
    fn github_prune_candidates(
        &self,
        registration: &Registration,
        remote: &desktop_core::GitHubRemote,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::GitHubPruneCandidate>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.github_prune_candidates(
                &worktree,
                remote,
                std::time::SystemTime::now(),
                cancel,
            ))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn collaboration_remotes(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RemoteInventory, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.collaboration_remotes(&worktree, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn compare_pull_paths(
        &self,
        registration: &Registration,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<(BranchComparison, Vec<Change>), desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.compare_pull_paths(&worktree, range, cancel)
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn github_assignment(
        &self,
        registration: &Registration,
        origin: &str,
    ) -> Result<Option<desktop_core::GitHubAccount>, desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The profile reader is unavailable.")?
            .github_assignment(registration, origin)
            .map_err(|_| "Could not read the repository's GitHub assignment.".into())
    }

    fn assign_github_account(
        &self,
        registration: &Registration,
        origin: &str,
        account: Option<&desktop_core::GitHubAccount>,
    ) -> Result<(), desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The profile writer is unavailable.")?
            .assign_github_account(registration, origin, account)
            .map_err(|_| "Could not save the repository's GitHub assignment.".into())
    }

    fn review_ssh_host(
        &self,
        registration: &Registration,
        remote: &str,
        push: bool,
        key: &str,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::SshHostReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_ssh_host(&worktree, remote, push, key, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn pending_tags(
        &self,
        registration: &Registration,
        remote: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::PendingTag>, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.pending_tags(&worktree, remote, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_remote_ref(
        &self,
        registration: &Registration,
        edit: desktop_core::RemoteRefEdit,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RemoteRefReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_remote_ref(&worktree, edit, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn review_remote_edit(
        &self,
        registration: &Registration,
        edit: desktop_core::RemoteEdit,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RemoteEditReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_remote_edit(&worktree, edit, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn clone_local(
        &self,
        request: desktop_core::CloneRepository,
        cancel: &CancelToken,
    ) -> Result<Registration, desktop_core::ServiceError> {
        self.with_destination(&request.destination, |target| {
            self.git.clone_repository(target, &request, cancel)?;
            self.open(target, &CancelToken::default()).map_err(|error| {
                desktop_core::ServiceError::new(error.kind, format!("The clone is on disk, but registration failed. Open its folder to retry registration. {error}"))
            })
        })
    }

    fn reclone_missing(
        &self,
        registration: &Registration,
        request: desktop_core::CloneRepository,
        cancel: &CancelToken,
    ) -> Result<Registration, desktop_core::ServiceError> {
        if !registration
            .path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(
                "The original folder now exists. Refresh or locate it before re-cloning.".into(),
            );
        }
        self.with_destination(&request.destination, |target| {
            self.git.clone_repository(target, &request, cancel)?;
            let verify = CancelToken::default();
            let register = || -> Result<Registration, desktop_core::ServiceError> {
                let worktree = self
                    .git
                    .discover(target, &verify)
                    .map_err(desktop_core::ServiceError::from)?;
                let location = self
                    .location(&worktree, &verify)
                    .map_err(desktop_core::ServiceError::from)?;
                if registration.path != worktree.root
                    && !registration
                        .path
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                {
                    return Err("The original folder reappeared.".into());
                }
                self.store
                    .lock()
                    .map_err(|_| "The profile writer is unavailable.".to_owned())?
                    .replace_missing_worktree(registration, &worktree, location)
                    .map_err(failed)
            };
            register().map_err(|error| {
                desktop_core::ServiceError::new(
                    error.kind,
                    format!("The clone is on disk, but the registration was not replaced. {error}"),
                )
            })
        })
    }

    fn review_sync(
        &self,
        registration: &Registration,
        kind: desktop_core::SyncKind,
        remote: Option<&str>,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::SyncReview, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .review_sync(&worktree, kind, remote, expected, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn remote_inventory(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<desktop_core::RemoteInventory, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            self.git.remote_inventory(&worktree, cancel)
        })
        .map_err(desktop_core::ServiceError::from)
    }

    fn sync_preferences(
        &self,
        registration: &Registration,
    ) -> Result<SyncPreferences, desktop_core::ServiceError> {
        self.store
            .lock()
            .map_err(|_| "The profile is unavailable.".to_owned())?
            .sync_preferences(registration)
            .map_err(failed)
    }

    fn background_fetch(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Option<LocalOutcome> {
        if cancel.is_cancelled() || !self.sync_preferences(registration).ok()?.background_fetch {
            return None;
        }
        let request = self
            .read_worktree_with_wait(registration, cancel, false, |worktree| {
                let expected = self.git.status(&worktree, cancel)?;
                let review =
                    self.git
                        .review_sync(&worktree, SyncKind::Fetch, None, &expected, cancel);
                Ok::<_, Error>(review.map(|review| LocalRequest {
                    expected,
                    action: LocalAction::Synchronize(review),
                }))
            })
            .ok()?
            .ok()?;
        if cancel.is_cancelled() || !self.sync_preferences(registration).ok()?.background_fetch {
            return None;
        }
        Some(self.mutate_local(registration, request, cancel))
    }
}

impl AssistedSources for GitRepositories {
    fn capture_conflict_suggestion(
        &self,
        registration: &Registration,
        expected: &desktop_core::Status,
        operation: &desktop_core::OperationDetails,
        path: &desktop_core::GitPath,
        snapshot_id: String,
        cancel: &CancelToken,
    ) -> Result<desktop_core::CapturedConflict, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.capture_conflict_suggestion(
                &worktree,
                expected,
                operation,
                path,
                snapshot_id,
                cancel,
            ))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn capture_assisted_content(
        &self,
        registration: &Registration,
        expected: &desktop_core::Status,
        selection: &[desktop_core::AssistedSelectedPath],
        cancel: &CancelToken,
    ) -> Result<desktop_core::AssistedCapture, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(
                self.git
                    .capture_assisted_content(&worktree, expected, selection, cancel),
            )
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }

    fn capture_assisted_index(
        &self,
        registration: &Registration,
        expected: &desktop_core::Status,
        cancel: &CancelToken,
    ) -> Result<desktop_core::StagedBasis, desktop_core::ServiceError> {
        self.read_worktree(registration, cancel, |worktree| {
            Ok::<_, Error>(self.git.capture_assisted_index(&worktree, expected, cancel))
        })
        .map_err(desktop_core::ServiceError::from)?
        .map_err(desktop_core::ServiceError::from)
    }
}
