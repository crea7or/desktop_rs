//! The foundation demo: four repositories that exist only in memory, served through the same
//! services a Git repository uses. `--exercise-simulated` and Shell's tests run on it, so the
//! demo exercises the real Changes, History and commit surfaces instead of a parallel UI.

use desktop_core::{
    BranchComparison, CancelToken, Change, ChangeKind, Commit, ComparisonRange, ComparisonSide,
    DiffError, DiffQuery, DiffReview, GitPath, GraphPart, GraphTips, HistoryCursor, HistoryPage,
    HistoryReadError, Inspection, ObjectFormat, ObjectId, Reference, Registration, RepositoryId,
    RepositoryReads, RepositoryWatch, ServiceError, SessionOutcome, SessionService, Snapshot,
    Status, Worktree,
};
use std::collections::HashMap;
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

#[cfg(test)]
thread_local! {
    /// Reading the graph's commits fails while this is set.
    pub(crate) static GRAPH_COMMITS_FAIL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The patch every diff has; without one, diffs are unavailable.
    pub(crate) static PATCH: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
}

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

fn graph_history() -> Vec<Commit> {
    let mut commits = vec![commit(
        4,
        Some(2),
        "Try the integration",
        "2024-05-04T10:00:00+00:00",
    )];
    commits.extend(history().commits.iter().cloned());
    commits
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
                object: if branch == "integration" {
                    object(4)
                } else {
                    head.clone()
                },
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
    graphs: std::sync::Mutex<HashMap<RepositoryId, Vec<u8>>>,
}

impl DemoRepositories {
    pub fn new(paced: bool) -> Self {
        Self {
            paced,
            identity: Default::default(),
            graphs: Default::default(),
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

// Two branches: `main` with the history above and `integration` with one commit of its own.
impl desktop_core::HistoryGraph for DemoRepositories {
    fn graph_tips(&self, _: &Registration, _: &CancelToken) -> Result<GraphTips, ServiceError> {
        let head = object(3);
        Ok(GraphTips {
            format: ObjectFormat::Sha1,
            head: Some(head.clone()),
            branch: Some("refs/heads/main".into()),
            default: Some("refs/heads/main".into()),
            branches: vec![
                ("refs/heads/main".into(), head),
                ("refs/heads/integration".into(), object(4)),
            ],
            boundary: Vec::new(),
        })
    }

    fn stream_graph(
        &self,
        _: &Registration,
        from: &[ObjectId],
        without: &[ObjectId],
        cancel: &CancelToken,
        part: &mut (dyn FnMut(GraphPart) -> bool + Send),
    ) -> Result<(), ServiceError> {
        // Newest first, so a child has always been seen before its parent.
        let mut reached: Vec<_> = from.to_vec();
        let mut left_out: Vec<_> = without.to_vec();
        for commit in graph_history() {
            if left_out.contains(&commit.id) {
                left_out.extend(commit.parents);
                continue;
            }
            if !reached.contains(&commit.id) {
                continue;
            }
            if cancel.is_cancelled() {
                return Ok(());
            }
            reached.extend(commit.parents.iter().cloned());
            let time = crate::time::parse(&commit.committed_at).map_or(0, |time| time.unix);
            let mut one = GraphPart::default();
            one.push(
                time,
                commit.id.raw(),
                commit.parents.iter().map(ObjectId::raw),
            );
            if !part(one) {
                return Ok(());
            }
            if self.paced {
                thread::sleep(Duration::from_millis(250));
            }
        }
        Ok(())
    }

    fn graph_commits(
        &self,
        _: &Registration,
        ids: &[ObjectId],
        _: &CancelToken,
    ) -> Result<Vec<Commit>, ServiceError> {
        #[cfg(test)]
        if GRAPH_COMMITS_FAIL.get() {
            return Err(unavailable("The graph"));
        }
        let history = graph_history();
        Ok(ids
            .iter()
            .filter_map(|id| history.iter().find(|commit| commit.id == *id).cloned())
            .collect())
    }

    fn load_graph(&self, registration: &Registration) -> Option<Vec<u8>> {
        self.graphs.lock().ok()?.get(&registration.id).cloned()
    }

    fn save_graph(&self, registration: &Registration, bytes: &[u8]) {
        if let Ok(mut graphs) = self.graphs.lock() {
            graphs.insert(registration.id, bytes.to_vec());
        }
    }
}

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
        #[cfg(test)]
        if let Some(patch) = PATCH.with_borrow(Clone::clone) {
            return Ok(DiffReview {
                document: desktop_core::diff::Document::parse(patch).expect("a fixture patch"),
                selection_unavailable: None,
                basis: "",
                images: None,
            });
        }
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
