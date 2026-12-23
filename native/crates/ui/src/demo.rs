//! The foundation demo: four repositories that exist only in memory, served through the same
//! services a Git repository uses. `--exercise-simulated` and Shell's tests run on it, so the
//! demo exercises the real Changes, History and commit surfaces instead of a parallel UI.

use desktop_core::{
    BranchComparison, CancelToken, Change, ChangeKind, Commit, ComparisonRange, ComparisonSide,
    DiffError, DiffQuery, DiffReview, GitPath, HistoryCursor, HistoryPage, HistoryReadError,
    Inspection, ObjectFormat, ObjectId, Reference, Registration, RepositoryId, RepositoryReads,
    RepositoryWatch, ServiceError, SessionOutcome, SessionService, Snapshot, Status, Worktree,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::{thread, time::Duration};

/// The demo's repositories: two that load, one that is missing and one that fails.
pub const REPOSITORIES: [(RepositoryId, &str); 4] = [
    (RepositoryId(1), "Example project"),
    (RepositoryId(2), "Second project"),
    (RepositoryId(3), "Missing project"),
    (RepositoryId(4), "Unavailable project"),
];

/// The branches each loaded demo repository has; the first is checked out.
pub const BRANCHES: [&str; 3] = ["main", "integration", "prototype"];

/// How many untracked files a loaded demo repository reports, enough to need virtualization.
pub const CHANGES: usize = 1000;

pub const UNAVAILABLE: &str =
    "The simulated repository is unavailable. Select another repository or retry.";

/// The registrations the demo starts with.
pub fn registrations() -> Vec<Registration> {
    REPOSITORIES
        .into_iter()
        .map(|(id, label)| Registration {
            id,
            path: root(id),
            alias: Some(label.to_owned()),
            git_dir: None,
            location: None,
        })
        .collect()
}

fn root(id: RepositoryId) -> PathBuf {
    PathBuf::from(format!("demo-repository-{}", id.0))
}

fn object(seed: u8) -> ObjectId {
    let hex = format!("{seed:02x}").repeat(20);
    ObjectId::parse(hex.as_bytes(), ObjectFormat::Sha1).expect("a demo object id")
}

fn commit(seed: u8, parent: Option<u8>, summary: &str, authored_at: &str) -> Commit {
    Commit {
        id: object(seed),
        parents: parent.map(object).into_iter().collect(),
        author: "Mona Lisa".into(),
        author_email: "mona@example.com".into(),
        authored_at: authored_at.into(),
        committer: "Mona Lisa".into(),
        committer_email: "mona@example.com".into(),
        committed_at: authored_at.into(),
        summary: summary.into(),
        body: String::new(),
        trailers: Vec::new(),
    }
}

fn history() -> HistoryPage {
    HistoryPage {
        commits: vec![
            commit(
                3,
                Some(2),
                "Describe the example",
                "2024-05-03T10:00:00+00:00",
            ),
            commit(
                2,
                Some(1),
                "Add the example files",
                "2024-05-02T10:00:00+00:00",
            ),
            commit(1, None, "Initial commit", "2024-05-01T10:00:00+00:00"),
        ]
        .into(),
        offset: 0,
        next: None,
        local_only: Default::default(),
    }
}

/// A loaded demo repository: `main` checked out with many untracked files.
pub fn inspection(id: RepositoryId) -> Inspection {
    let root = root(id);
    let head = object(3);
    Inspection {
        stashes: Vec::new(),
        worktree: Worktree {
            git_dir: root.join(".git"),
            common_dir: root.join(".git"),
            root,
            object_format: ObjectFormat::Sha1,
            shallow: false,
        },
        status: Status {
            branch: Some(BRANCHES[0].into()),
            head: Some(head.clone()),
            upstream: None,
            divergence: None,
            changes: (0..CHANGES)
                .map(|index| Change {
                    path: GitPath::new(format!("fixture-{index:04}.txt").into_bytes()),
                    original: None,
                    kind: ChangeKind::Untracked,
                    index: b'.',
                    worktree: b'?',
                    submodule: None,
                })
                .collect(),
        },
        refs: BRANCHES
            .into_iter()
            .map(|branch| Reference {
                name: format!("refs/heads/{branch}"),
                object: head.clone(),
                upstream: None,
                worktree: None,
                symbolic_target: None,
                tag_commit: None,
                committed_at: None,
            })
            .collect(),
        history: history(),
        history_error: None,
        recent_branches: Vec::new(),
        operation: None,
    }
}

/// The demo's session and repository services. When paced, loading takes a moment, as Git
/// does, so cancellation and activation during a load can be exercised. The global Git
/// identity is kept in memory, so the welcome flow can save one without touching Git.
pub struct DemoRepositories {
    paced: bool,
    identity: std::sync::Mutex<(String, String)>,
}

impl DemoRepositories {
    pub fn new(paced: bool) -> Self {
        Self {
            paced,
            identity: Default::default(),
        }
    }
}

impl SessionService for DemoRepositories {
    fn load(
        &self,
        repository: RepositoryId,
        _: Option<&Registration>,
        cancel: CancelToken,
    ) -> SessionOutcome {
        let steps = match (self.paced, repository) {
            (false, _) => 0,
            (true, RepositoryId(1)) => 24,
            (true, _) => 4,
        };
        for _ in 0..steps {
            if cancel.is_cancelled() {
                return SessionOutcome::Cancelled;
            }
            thread::sleep(Duration::from_millis(25));
        }
        match repository.0 {
            1 | 2 => SessionOutcome::Ready(Snapshot {
                rows: CHANGES,
                inspection: Some(Arc::new(inspection(repository))),
            }),
            3 => SessionOutcome::Missing,
            _ => SessionOutcome::Failed(UNAVAILABLE.into()),
        }
    }
}

struct Watch;

impl RepositoryWatch for Watch {}

fn unavailable(action: &str) -> ServiceError {
    ServiceError::unavailable(format!("{action} is unavailable in the demo."))
}

// The demo refuses writes, remote work and assisted captures through the services' defaults.
impl desktop_core::LocalWrites for DemoRepositories {
    fn set_global_identity(
        &self,
        name: &str,
        email: &str,
        _: &CancelToken,
    ) -> Result<(), ServiceError> {
        if name.trim().is_empty() || !email.contains('@') {
            return Err("Enter a name and a valid email address.".into());
        }
        *self
            .identity
            .lock()
            .map_err(|_| unavailable("The identity"))? = (name.to_owned(), email.to_owned());
        Ok(())
    }
}

impl desktop_core::RemoteOperations for DemoRepositories {}

impl desktop_core::AssistedSources for DemoRepositories {}

impl desktop_core::HistoryGraph for DemoRepositories {}

impl RepositoryReads for DemoRepositories {
    fn global_identity(&self, _: &CancelToken) -> Result<(String, String), ServiceError> {
        Ok(self
            .identity
            .lock()
            .map_err(|_| unavailable("The identity"))?
            .clone())
    }

    fn open(&self, _: &Path, _: &CancelToken) -> Result<Registration, ServiceError> {
        Err(unavailable("Adding a repository"))
    }

    fn locate(
        &self,
        _: &Registration,
        _: &Path,
        _: &CancelToken,
    ) -> Result<Registration, ServiceError> {
        Err(unavailable("Locating a repository"))
    }

    fn forget(&self, _: &Registration) -> Result<(), ServiceError> {
        Ok(())
    }

    fn diff(
        &self,
        _: &Registration,
        _: &DiffQuery,
        _: bool,
        _: &CancelToken,
    ) -> Result<DiffReview, DiffError> {
        Err(DiffError::Unavailable(
            "Diffs are unavailable in the demo.".into(),
        ))
    }

    fn set_alias(&self, _: &Registration, _: Option<String>) -> Result<Registration, ServiceError> {
        Err(unavailable("Renaming a repository"))
    }

    fn open_main(&self, _: &Registration, _: &CancelToken) -> Result<Registration, ServiceError> {
        Err(unavailable("Opening the main worktree"))
    }

    fn changed_paths(
        &self,
        _: &Registration,
        _: &[Commit],
        _: &CancelToken,
    ) -> Result<Vec<Change>, ServiceError> {
        Ok(Vec::new())
    }

    fn watch(
        &self,
        _: &Worktree,
        _: Box<dyn Fn() + Send>,
    ) -> Result<Box<dyn RepositoryWatch>, ServiceError> {
        Ok(Box::new(Watch))
    }

    fn history_page(
        &self,
        _: &Registration,
        _: &HistoryCursor,
        _: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError> {
        Ok(history())
    }

    fn compare(
        &self,
        _: &Registration,
        _: &ComparisonRange,
        _: &CancelToken,
    ) -> Result<BranchComparison, HistoryReadError> {
        let empty = HistoryPage {
            commits: Vec::new().into(),
            offset: 0,
            next: None,
            local_only: Default::default(),
        };
        Ok(BranchComparison {
            ahead: (0, empty.clone()),
            behind: (0, empty),
        })
    }

    fn comparison_page(
        &self,
        _: &Registration,
        _: &ComparisonRange,
        _: ComparisonSide,
        _: &HistoryCursor,
        _: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError> {
        Err(HistoryReadError::Failed(
            "Comparisons are unavailable in the demo.".into(),
        ))
    }
}
