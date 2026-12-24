use crate::{CancelToken, Registration};
use std::{
    fmt,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Commits' changed paths, with the lines they add and delete when the service counts them.
pub type ChangedPaths = (Vec<Change>, Option<(u64, u64)>);

pub trait RepositoryWatch: Send {}

/// Reads of repository state: registrations, status, history, diffs, worktrees and watches.
pub trait RepositoryReads: Send + Sync {
    /// What the repository list shows for a repository that is not open: its origin and the
    /// indicators. Reads local state only.
    fn summary(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<RepositorySummary, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Repository summaries are unavailable.",
        ))
    }

    fn worktrees(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<Vec<WorktreeEntry>, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Linked worktree inspection is unavailable.",
        ))
    }

    /// The global author identity (`user.name`, `user.email`); unset values are empty.
    fn global_identity(
        &self,
        _cancel: &CancelToken,
    ) -> Result<(String, String), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "The global Git identity is unavailable.",
        ))
    }

    fn commit_identity(
        &self,
        _registration: &Registration,
    ) -> Result<crate::CommitIdentity, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Commit identity settings are unavailable.",
        ))
    }

    fn recovery_review(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<crate::RecoveryReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Native recovery inspection is unavailable.",
        ))
    }

    fn stash_files(
        &self,
        _registration: &Registration,
        _stash: &ObjectId,
        _cancel: &CancelToken,
    ) -> Result<Vec<crate::StashFile>, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Stash inspection is unavailable.",
        ))
    }

    /// The root `.gitignore`, or `None` when the repository has none.
    fn ignore_file(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<Option<String>, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Ignored files are unavailable.",
        ))
    }

    fn local_path(
        &self,
        _registration: &Registration,
        _path: Option<&GitPath>,
        _cancel: &CancelToken,
    ) -> Result<PathBuf, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "The local path is unavailable.",
        ))
    }

    fn open(&self, path: &Path, cancel: &CancelToken) -> Result<Registration, crate::ServiceError>;

    fn locate(
        &self,
        registration: &Registration,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Registration, crate::ServiceError>;

    fn forget(&self, registration: &Registration) -> Result<(), crate::ServiceError>;

    fn diff(
        &self,
        registration: &Registration,
        query: &DiffQuery,
        expanded_limit: bool,
        cancel: &CancelToken,
    ) -> Result<DiffReview, DiffError>;

    fn set_alias(
        &self,
        registration: &Registration,
        alias: Option<String>,
    ) -> Result<Registration, crate::ServiceError>;

    fn open_main(
        &self,
        registration: &Registration,
        cancel: &CancelToken,
    ) -> Result<Registration, crate::ServiceError>;

    fn changed_paths(
        &self,
        registration: &Registration,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<Vec<Change>, crate::ServiceError>;

    /// The commits' changed paths with the lines they add and delete, which Desktop shows
    /// beside the commit's byline. Services that cannot count report `None`.
    fn changed_paths_and_lines(
        &self,
        registration: &Registration,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<ChangedPaths, crate::ServiceError> {
        self.changed_paths(registration, commits, cancel)
            .map(|changes| (changes, None))
    }

    fn watch(
        &self,
        worktree: &Worktree,
        invalidate: Box<dyn Fn() + Send>,
    ) -> Result<Box<dyn RepositoryWatch>, crate::ServiceError>;

    fn history_page(
        &self,
        registration: &Registration,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError>;

    fn compare(
        &self,
        registration: &Registration,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<BranchComparison, HistoryReadError>;

    fn comparison_page(
        &self,
        registration: &Registration,
        range: &ComparisonRange,
        side: ComparisonSide,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, HistoryReadError>;
}

/// Local writes, the reviews that precede them, and local tools.
pub trait LocalWrites: Send + Sync {
    /// Saves the global author identity, as Desktop's Configure Git step does.
    fn set_global_identity(
        &self,
        _name: &str,
        _email: &str,
        _cancel: &CancelToken,
    ) -> Result<(), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "The global Git identity can't be saved here.",
        ))
    }

    fn review_history_edit(
        &self,
        _registration: &Registration,
        _edit: &crate::HistoryEdit,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::ReplayReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "History editing is unavailable.",
        ))
    }

    fn review_cherry_pick_destination(
        &self,
        _registration: &Registration,
        _destination: &crate::CherryPickDestination,
        _commits: &[ObjectId],
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::ReplayReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Cherry-pick destinations are unavailable.",
        ))
    }

    fn review_reset(
        &self,
        _registration: &Registration,
        _target: &ObjectId,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::ResetReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Reset review is unavailable.",
        ))
    }

    fn review_squash_merge(
        &self,
        _registration: &Registration,
        _source: &Reference,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::MergeReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Squash merge is unavailable.",
        ))
    }

    fn review_rebase(
        &self,
        _registration: &Registration,
        _source: &Reference,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::ReplayReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable("Rebase is unavailable."))
    }

    fn create_worktree(
        &self,
        _registration: &Registration,
        _request: CreateWorktree,
        _cancel: &CancelToken,
    ) -> Result<PathBuf, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Linked worktree creation is unavailable.",
        ))
    }

    fn edit_worktree(
        &self,
        _registration: &Registration,
        _entry: &WorktreeEntry,
        _edit: WorktreeEdit,
        _cancel: &CancelToken,
    ) -> Result<WorktreeEditResult, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Linked worktree editing is unavailable.",
        ))
    }

    fn review_replay(
        &self,
        _registration: &Registration,
        _kind: crate::ReplayKind,
        _commits: &[ObjectId],
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::ReplayReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "History operations are unavailable.",
        ))
    }

    fn review_merge(
        &self,
        _registration: &Registration,
        _source: &Reference,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::MergeReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable("Merge is unavailable."))
    }

    fn review_operation_step(
        &self,
        _registration: &Registration,
        _step: &crate::OperationStep,
        _operation: &OperationDetails,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::OperationStepReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Merge recovery is unavailable.",
        ))
    }

    fn capture_index(
        &self,
        _registration: &Registration,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::StagedBasis, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Staged commit review is unavailable.",
        ))
    }

    /// Replaces the root `.gitignore` with `text`, refusing when it no longer matches `original`.
    fn save_ignore_file(
        &self,
        _registration: &Registration,
        _original: Option<&str>,
        _text: &str,
        _cancel: &CancelToken,
    ) -> Result<(), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Ignored files are unavailable.",
        ))
    }

    fn commit_attribution(
        &self,
        _registration: &Registration,
        _expected: &Status,
        _amend: bool,
        _cancel: &CancelToken,
    ) -> Result<crate::CommitAttribution, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Commit identity is unavailable.",
        ))
    }

    fn launch_tool(
        &self,
        _registration: &Registration,
        _tool: crate::ToolLaunch,
        _cancel: &CancelToken,
    ) -> Result<(), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "The external tool is unavailable.",
        ))
    }

    fn capture_commit(
        &self,
        _registration: &Registration,
        _status: &Status,
        _paths: &[Change],
        _cancel: &CancelToken,
    ) -> Result<crate::CommitBasis, crate::ServiceError> {
        Err("The commit selection could not be captured.".into())
    }

    /// Creates a repository. The text says what the user still has to do, if anything.
    fn create_local(
        &self,
        _request: crate::CreateRepository,
        _cancel: &CancelToken,
    ) -> Result<(Registration, Option<String>), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Repository creation is unavailable.",
        ))
    }

    fn mutate_local(
        &self,
        _registration: &Registration,
        _request: crate::LocalRequest,
        _cancel: &CancelToken,
    ) -> crate::LocalOutcome {
        crate::LocalOutcome::Refused("Local writes are unavailable.".into())
    }
}

/// Remotes: clone, synchronization, remote editing and GitHub assignment.
pub trait RemoteOperations: Send + Sync {
    fn github_prune_candidates(
        &self,
        _registration: &Registration,
        _remote: &crate::GitHubRemote,
        _cancel: &CancelToken,
    ) -> Result<Vec<crate::GitHubPruneCandidate>, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Branch pruning review is unavailable.",
        ))
    }

    fn collaboration_remotes(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<RemoteInventory, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "GitHub remote association is unavailable.",
        ))
    }

    fn compare_pull_paths(
        &self,
        _registration: &Registration,
        _range: &ComparisonRange,
        _cancel: &CancelToken,
    ) -> Result<(BranchComparison, Vec<Change>), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Local pull request preview is unavailable.",
        ))
    }

    fn github_assignment(
        &self,
        _registration: &Registration,
        _origin: &str,
    ) -> Result<Option<crate::GitHubAccount>, crate::ServiceError> {
        Ok(None)
    }

    fn assign_github_account(
        &self,
        _registration: &Registration,
        _origin: &str,
        _account: Option<&crate::GitHubAccount>,
    ) -> Result<(), crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Repository account assignment is unavailable.",
        ))
    }

    fn clone_local(
        &self,
        _request: CloneRepository,
        _cancel: &CancelToken,
    ) -> Result<Registration, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Local clone is unavailable.",
        ))
    }

    fn reclone_missing(
        &self,
        _registration: &Registration,
        _request: CloneRepository,
        _cancel: &CancelToken,
    ) -> Result<Registration, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Re-cloning missing repositories is unavailable.",
        ))
    }

    fn review_sync(
        &self,
        _registration: &Registration,
        _kind: SyncKind,
        _remote: Option<&str>,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<SyncReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Synchronization is unavailable.",
        ))
    }

    fn review_remote_edit(
        &self,
        _registration: &Registration,
        _edit: RemoteEdit,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<RemoteEditReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Remote editing is unavailable.",
        ))
    }

    fn review_remote_ref(
        &self,
        _registration: &Registration,
        _edit: RemoteRefEdit,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<RemoteRefReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Remote branch and tag changes are unavailable.",
        ))
    }

    fn remote_inventory(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Result<RemoteInventory, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Remote configuration is unavailable.",
        ))
    }

    fn pending_tags(
        &self,
        _registration: &Registration,
        _remote: &str,
        _cancel: &CancelToken,
    ) -> Result<Vec<PendingTag>, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Remote tag inspection is unavailable.",
        ))
    }

    fn review_ssh_host(
        &self,
        _registration: &Registration,
        _remote: &str,
        _push: bool,
        _key: &str,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<SshHostReview, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "SSH host approval is unavailable.",
        ))
    }

    fn sync_preferences(
        &self,
        _registration: &Registration,
    ) -> Result<SyncPreferences, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Repository synchronization preferences are unavailable.",
        ))
    }

    fn background_fetch(
        &self,
        _registration: &Registration,
        _cancel: &CancelToken,
    ) -> Option<crate::LocalOutcome> {
        None
    }
}

/// Captures of repository content for assisted commit messages and conflict suggestions.
pub trait AssistedSources: Send + Sync {
    fn capture_conflict_suggestion(
        &self,
        _registration: &Registration,
        _expected: &Status,
        _operation: &OperationDetails,
        _path: &GitPath,
        _snapshot_id: String,
        _cancel: &CancelToken,
    ) -> Result<crate::CapturedConflict, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Conflict assistance is unavailable.",
        ))
    }

    fn capture_assisted_content(
        &self,
        _registration: &Registration,
        _expected: &Status,
        _selection: &[crate::AssistedSelectedPath],
        _cancel: &CancelToken,
    ) -> Result<crate::AssistedCapture, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Assisted content capture is unavailable.",
        ))
    }

    fn capture_assisted_index(
        &self,
        _registration: &Registration,
        _expected: &Status,
        _cancel: &CancelToken,
    ) -> Result<crate::StagedBasis, crate::ServiceError> {
        Err(crate::ServiceError::unavailable(
            "Assisted commit capture is unavailable.",
        ))
    }
}

/// Everything a repository offers. Shell holds one and hands surfaces the capability they need.
pub trait RepositoryService:
    RepositoryReads + LocalWrites + RemoteOperations + AssistedSources + crate::HistoryGraph
{
}

impl<T: RepositoryReads + LocalWrites + RemoteOperations + AssistedSources + crate::HistoryGraph>
    RepositoryService for T
{
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConflictSide {
    #[default]
    Ours,
    Theirs,
    Base,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffQuery {
    Worktree {
        head: Option<ObjectId>,
        change: Change,
        conflict: ConflictSide,
    },
    Staged {
        head: Option<ObjectId>,
        change: Change,
    },
    Commit {
        id: ObjectId,
        first_parent: Option<ObjectId>,
        path: GitPath,
    },
    Revisions {
        base: Option<ObjectId>,
        tip: ObjectId,
        path: GitPath,
    },
    MergeBase {
        base: ObjectId,
        tip: ObjectId,
        path: GitPath,
    },
}

impl DiffQuery {
    /// The working change this shows, when it shows one.
    pub fn change(&self) -> Option<&Change> {
        match self {
            Self::Worktree { change, .. } | Self::Staged { change, .. } => Some(change),
            _ => None,
        }
    }

    pub fn path(&self) -> &GitPath {
        match self {
            Self::Worktree { change, .. } | Self::Staged { change, .. } => &change.path,
            Self::Commit { path, .. }
            | Self::Revisions { path, .. }
            | Self::MergeBase { path, .. } => path,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffError {
    Changed,
    Large,
    Unavailable(String),
}

pub struct DiffReview {
    pub document: crate::diff::Document,
    pub selection_unavailable: Option<&'static str>,
    pub basis: &'static str,
    pub images: Option<Result<DiffImages, String>>,
}

#[derive(PartialEq, Eq)]
pub struct DiffImages {
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum HistoryReadError {
    Stale,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worktree {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub object_format: ObjectFormat,
    pub shallow: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFormat {
    Sha1,
    Sha256,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    pub fn parse(bytes: &[u8], format: ObjectFormat) -> Option<Self> {
        let length = match format {
            ObjectFormat::Sha1 => 40,
            ObjectFormat::Sha256 => 64,
        };
        (bytes.len() == length && bytes.iter().all(u8::is_ascii_hexdigit))
            .then(|| Self(String::from_utf8_lossy(bytes).into_owned()))
    }

    pub(crate) fn from_hex(text: String) -> Self {
        Self(text)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn short(&self) -> &str {
        &self.0[..8]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GitPath(Vec<u8>);

impl GitPath {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Display for GitPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use fmt::Write;
        for character in String::from_utf8_lossy(&self.0).chars() {
            match character {
                '\t' => f.write_str("\\t")?,
                '\r' => f.write_str("\\r")?,
                '\n' => f.write_str("\\n")?,
                c if c.is_control() => write!(f, "{}", c.escape_unicode())?,
                c => f.write_char(c)?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Tracked,
    Renamed,
    Conflicted,
    Untracked,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Change {
    pub path: GitPath,
    pub original: Option<GitPath>,
    pub kind: ChangeKind,
    pub index: u8,
    pub worktree: u8,
    pub submodule: Option<[u8; 4]>,
}

/// What tells one status record from another. A staged deletion and a new file can share a path.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ChangeKey {
    pub path: GitPath,
    pub untracked: bool,
}

impl Change {
    pub fn key(&self) -> ChangeKey {
        ChangeKey {
            path: self.path.clone(),
            untracked: self.kind == ChangeKind::Untracked,
        }
    }

    pub fn is_staged(&self) -> bool {
        self.kind != ChangeKind::Untracked && self.index != b'.'
    }

    pub fn description(&self) -> String {
        match self.kind {
            ChangeKind::Untracked => "Untracked".into(),
            ChangeKind::Conflicted => "Conflicted".into(),
            _ => {
                let name = |code| match code {
                    b'A' => "Added",
                    b'M' => "Modified",
                    b'D' => "Deleted",
                    b'R' => "Renamed",
                    b'C' => "Copied",
                    b'T' => "Type changed",
                    _ => "Changed",
                };
                match (self.index, self.worktree) {
                    (b'.', b'.') => "Changed".into(),
                    (index, b'.') => format!("Staged {}", name(index).to_lowercase()),
                    (b'.', worktree) => name(worktree).into(),
                    (index, worktree) => {
                        format!("Staged {} · {}", name(index).to_lowercase(), name(worktree))
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    pub branch: Option<String>,
    pub head: Option<ObjectId>,
    pub upstream: Option<String>,
    pub divergence: Option<(u64, u64)>,
    pub changes: Vec<Change>,
}

impl Status {
    /// The staged paths, prepared for many comparisons.
    pub fn staged_paths(&self) -> StagedPaths {
        let mut staged = StagedPaths::default();
        for path in self
            .changes
            .iter()
            .filter(|change| change.is_staged())
            .flat_map(|change| std::iter::once(&change.path).chain(&change.original))
        {
            let path = StagedPaths::comparable(path);
            for folder in StagedPaths::folders(&path) {
                staged.folders.insert(folder.to_vec());
            }
            staged.paths.insert(path);
        }
        staged
    }
}

/// See [`Status::staged_paths`]. Windows ignores case in paths.
#[derive(Default)]
pub struct StagedPaths {
    paths: std::collections::HashSet<Vec<u8>>,
    /// Every folder above one of them.
    folders: std::collections::HashSet<Vec<u8>>,
}

impl StagedPaths {
    fn comparable(path: &GitPath) -> Vec<u8> {
        if cfg!(windows) {
            String::from_utf8_lossy(path.bytes())
                .to_lowercase()
                .into_bytes()
        } else {
            path.bytes().to_vec()
        }
    }

    fn folders(path: &[u8]) -> impl Iterator<Item = &[u8]> {
        path.iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'/')
            .map(|(end, _)| &path[..end])
    }

    /// Whether a path is staged, lies in a folder with a staged file's name, or is a folder
    /// with a staged file in it.
    pub fn overlaps(&self, path: &GitPath) -> bool {
        if self.paths.is_empty() {
            return false;
        }
        let path = Self::comparable(path);
        self.paths.contains(&path)
            || self.folders.contains(&path)
            || Self::folders(&path).any(|folder| self.paths.contains(folder))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub object: ObjectId,
    pub upstream: Option<String>,
    pub worktree: Option<GitPath>,
    pub symbolic_target: Option<String>,
    pub tag_commit: Option<ObjectId>,
    /// When the commit it points at was committed, in Unix seconds.
    pub committed_at: Option<i64>,
}

/// The branch Desktop lists under "Default branch": the local branch for the remote's HEAD
/// (origin's first), else that remote branch, else a local `main` or `master`.
pub fn default_branch(refs: &[Reference]) -> Option<String> {
    let exists = |name: &str| refs.iter().any(|reference| reference.name == name);
    let mut heads: Vec<_> = refs
        .iter()
        .filter(|reference| {
            reference.name.starts_with("refs/remotes/") && reference.name.ends_with("/HEAD")
        })
        .filter_map(|reference| {
            Some((
                reference.name.as_str(),
                reference.symbolic_target.as_deref()?,
            ))
        })
        .collect();
    heads.sort_by_key(|(name, _)| *name != "refs/remotes/origin/HEAD");
    if let Some((name, target)) = heads.first() {
        let prefix = name.strip_suffix("HEAD").unwrap_or(name);
        if let Some(branch) = target.strip_prefix(prefix) {
            let local = format!("refs/heads/{branch}");
            if exists(&local) {
                return Some(local);
            }
            if exists(target) {
                return Some((*target).to_owned());
            }
        }
    }
    ["refs/heads/main", "refs/heads/master"]
        .into_iter()
        .find(|name| exists(name))
        .map(str::to_owned)
}

/// Whether Desktop's branch list shows a reference: not symbolic references such as
/// `origin/HEAD`, and not remote branches that a local branch tracks or shares a name with.
pub fn listed_in_branch_foldout(reference: &Reference, refs: &[Reference]) -> bool {
    if reference.symbolic_target.is_some() {
        return false;
    }
    let Some(remote) = reference.name.strip_prefix("refs/remotes/") else {
        return true;
    };
    let short = remote.split_once('/').map_or(remote, |(_, branch)| branch);
    !refs.iter().any(|local| {
        local.name.starts_with("refs/heads/")
            && (local.upstream.as_deref() == Some(reference.name.as_str())
                || local.name.strip_prefix("refs/heads/") == Some(short))
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoteInventory {
    pub remotes: Vec<ConfiguredRemote>,
    pub has_rewrites: bool,
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub divergence: Option<(u64, u64)>,
}

/// Desktop's repository list row data (`app/src/ui/repositories-list/group-repositories.ts`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepositorySummary {
    /// The display fetch URL of `origin`, or of the only remote.
    pub origin: Option<String>,
    /// Commits ahead of and behind the upstream of the checked-out branch.
    pub divergence: Option<(u64, u64)>,
    /// Whether the working tree has uncommitted changes.
    pub changed: bool,
}

impl RepositorySummary {
    /// The GitHub.com owner the list groups this repository under.
    pub fn github_owner(&self) -> Option<String> {
        github_owner(self.origin.as_deref()?)
    }
}

/// The owner of a GitHub.com remote URL in the HTTPS, SSH or scp-like form.
pub fn github_owner(url: &str) -> Option<String> {
    let url = url.trim();
    let (authority, path) = match ["https://", "http://", "ssh://", "git://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
    {
        Some(rest) => rest.split_once('/')?,
        // scp-like: [user@]host:owner/repository
        None => url.split_once(':')?,
    };
    let host = authority.rsplit('@').next()?;
    let host = host.split(':').next()?;
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let mut segments = path.trim_start_matches('/').split('/');
    let owner = segments.next().filter(|owner| !owner.is_empty())?;
    segments
        .next()
        .filter(|repository| !repository.is_empty())
        .map(|_| owner.to_owned())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ConfiguredRemote {
    pub name: String,
    /// Display values only. Git configuration supplies execution targets.
    pub fetch_urls: Vec<String>,
    /// Display values for explicitly configured push URLs.
    pub push_urls: Vec<String>,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncKind {
    Fetch,
    FetchPrune,
    Pull,
    Push,
    PushTo,
    ForcePush,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncPreferences {
    pub push_after_commit: bool,
    pub background_fetch: bool,
}

impl SyncKind {
    pub fn is_fetch(self) -> bool {
        matches!(self, Self::Fetch | Self::FetchPrune)
    }

    pub fn is_push(self) -> bool {
        matches!(self, Self::Push | Self::PushTo | Self::ForcePush)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fetch => "Fetch",
            Self::FetchPrune => "Fetch and prune",
            Self::Pull => "Pull",
            Self::Push => "Push",
            Self::PushTo => "Push branch to remote",
            Self::ForcePush => "Force push with lease",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SyncReview {
    pub kind: SyncKind,
    pub remote: String,
    pub peer: RemoteEndpoint,
    pub branch: Option<SyncBranch>,
    pub fetch_refs: Vec<String>,
    pub pull_strategy: Option<PullStrategy>,
    pub rewrite: Option<PushRewrite>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PushRewrite {
    pub incoming: u64,
    pub outgoing: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PullStrategy {
    FastForwardOnly,
    Merge { no_fast_forward: bool },
    Rebase,
    InteractiveRebase,
    PreserveMerges,
}

impl PullStrategy {
    pub fn rebase_mode(self) -> Option<crate::RebaseMode> {
        match self {
            Self::Rebase => Some(crate::RebaseMode::Linear),
            Self::InteractiveRebase => Some(crate::RebaseMode::Interactive),
            Self::PreserveMerges => Some(crate::RebaseMode::PreserveMerges),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum RemoteEndpoint {
    Disk(PathBuf),
    Https(String),
    Ssh(String),
}

impl RemoteEndpoint {
    pub fn display(&self) -> std::borrow::Cow<'_, str> {
        match self {
            Self::Disk(path) => path.to_string_lossy(),
            Self::Https(address) | Self::Ssh(address) => address.as_str().into(),
        }
    }

    pub fn is_online(&self) -> bool {
        !matches!(self, Self::Disk(_))
    }
}

impl SyncReview {
    pub fn label(&self) -> &'static str {
        if self.branch.as_ref().is_some_and(|branch| branch.publish) {
            "Publish branch"
        } else {
            self.kind.label()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct SyncBranch {
    pub remote_ref: String,
    pub tracking_ref: String,
    pub remote_tip: Option<ObjectId>,
    pub prior_tracking_tip: Option<ObjectId>,
    pub publish: bool,
}

pub struct CloneRepository {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub branch: Option<String>,
    pub download_lfs: bool,
    pub initialize_submodules: bool,
}

pub fn clone_folder_name(source: &str) -> Option<&str> {
    let source = source.trim_end_matches(['/', '\\']);
    let source = if let Some((_user, route)) = source.split_once('@') {
        route
            .split_once(':')
            .filter(|_| !source.contains("://"))
            .map_or(source, |(_, path)| path)
    } else {
        source
    };
    let basename = source.rsplit(['/', '\\']).next()?;
    let name = if basename.eq_ignore_ascii_case(".git") {
        return None;
    } else {
        basename.strip_suffix(".git").unwrap_or(basename)
    };
    valid_clone_folder_name(name).then_some(name)
}

pub fn valid_clone_folder_name(name: &str) -> bool {
    if name.is_empty()
        || name.eq_ignore_ascii_case(".git")
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|character| character.is_control() || r#"<>:"/\|?*"#.contains(character))
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

#[cfg(test)]
mod clone_path_tests {
    use super::*;

    fn named(name: &str, upstream: Option<&str>, target: Option<&str>) -> Reference {
        Reference {
            name: name.to_owned(),
            object: ObjectId::parse(
                b"0123456789abcdef0123456789abcdef01234567",
                ObjectFormat::Sha1,
            )
            .unwrap(),
            upstream: upstream.map(str::to_owned),
            worktree: None,
            symbolic_target: target.map(str::to_owned),
            tag_commit: None,
            committed_at: None,
        }
    }

    #[test]
    fn branch_foldout_follows_desktops_default_and_remote_rules() {
        let refs = vec![
            named("refs/heads/compare-demo", None, None),
            named(
                "refs/heads/feature",
                Some("refs/remotes/origin/feature"),
                None,
            ),
            named(
                "refs/remotes/origin/HEAD",
                None,
                Some("refs/remotes/origin/feature"),
            ),
            named("refs/remotes/origin/feature", None, None),
            named("refs/remotes/origin/compare-demo", None, None),
            named("refs/remotes/origin/only-remote", None, None),
            named("refs/tags/v1", None, None),
        ];
        assert_eq!(default_branch(&refs).as_deref(), Some("refs/heads/feature"));
        let listed: Vec<_> = refs
            .iter()
            .filter(|reference| listed_in_branch_foldout(reference, &refs))
            .map(|reference| reference.name.as_str())
            .collect();
        assert_eq!(
            listed,
            [
                "refs/heads/compare-demo",
                "refs/heads/feature",
                "refs/remotes/origin/only-remote",
                "refs/tags/v1"
            ]
        );
        // Without a local copy, the remote's default branch itself is the default.
        let remote_only = vec![
            named(
                "refs/remotes/origin/HEAD",
                None,
                Some("refs/remotes/origin/trunk"),
            ),
            named("refs/remotes/origin/trunk", None, None),
            named("refs/heads/master", None, None),
        ];
        assert_eq!(
            default_branch(&remote_only).as_deref(),
            Some("refs/remotes/origin/trunk")
        );
        // Without a remote HEAD, a local main or master.
        assert_eq!(
            default_branch(&remote_only[2..]).as_deref(),
            Some("refs/heads/master")
        );
        assert_eq!(default_branch(&refs[..1]), None);
    }

    #[test]
    fn github_owners_come_from_github_com_remotes_only() {
        for (url, owner) in [
            ("https://github.com/desktop/desktop.git", Some("desktop")),
            ("https://user@github.com/octo/repo", Some("octo")),
            ("git@github.com:octo/repo.git", Some("octo")),
            ("ssh://git@github.com:22/octo/repo.git", Some("octo")),
            ("https://ghe.example.com/team/repo.git", None),
            ("https://github.com/octo", None),
            ("/srv/git/repo.git", None),
            (r"C:\repos\origin.git", None),
        ] {
            assert_eq!(github_owner(url).as_deref(), owner, "{url}");
        }
    }

    #[test]
    fn derived_names_stay_one_component_on_windows() {
        for source in [
            "https://example.invalid/owner/Hello-World.git",
            "git@example.invalid:owner/Hello-World.git",
            r"C:\tests\nested\Hello-World.git",
            r"x..\..\..\Hello-World",
        ] {
            assert_eq!(clone_folder_name(source), Some("Hello-World"));
        }
        for source in [
            "..",
            "",
            ".git",
            "https://example.invalid/owner/PRN.txt",
            "repo/LPT¹.txt",
            "repo/name.",
        ] {
            assert_eq!(clone_folder_name(source), None);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteRefEdit {
    DeleteBranch(Reference),
    PublishTag {
        tag: Reference,
        remote: Option<String>,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoteRefReview {
    pub edit: RemoteRefEdit,
    pub remote: String,
    pub peer: RemoteEndpoint,
    pub reference: String,
}

pub struct PendingTag {
    pub tag: Reference,
    pub remote_tip: Option<ObjectId>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SshHostReview {
    pub remote: String,
    pub push: bool,
    pub host: String,
    pub key: String,
    pub fingerprint: String,
    pub peer: RemoteEndpoint,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteEdit {
    Add {
        name: String,
        peer: PathBuf,
    },
    SetFetch {
        name: String,
        peer: PathBuf,
    },
    SetPush {
        name: String,
        peer: PathBuf,
    },
    AppendUrl {
        name: String,
        push: bool,
        peer: PathBuf,
    },
    RemoveUrl {
        name: String,
        push: bool,
        index: usize,
    },
    Rename {
        name: String,
        new_name: String,
    },
    Remove {
        name: String,
    },
}

impl RemoteEdit {
    pub fn name(&self) -> &str {
        match self {
            Self::Add { name, .. }
            | Self::SetFetch { name, .. }
            | Self::SetPush { name, .. }
            | Self::AppendUrl { name, .. }
            | Self::RemoveUrl { name, .. }
            | Self::Rename { name, .. }
            | Self::Remove { name } => name,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Add { .. } => "Add remote",
            Self::SetFetch { .. } => "Change fetch URL",
            Self::SetPush { .. } => "Change push URL",
            Self::AppendUrl { push: true, .. } => "Add push URL",
            Self::AppendUrl { push: false, .. } => "Add fetch URL",
            Self::RemoveUrl { push: true, .. } => "Remove push URL",
            Self::RemoveUrl { push: false, .. } => "Remove fetch URL",
            Self::Rename { .. } => "Rename remote",
            Self::Remove { .. } => "Remove remote",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct RemoteEditReview {
    pub edit: RemoteEdit,
    pub basis: [u8; 32],
    pub tracking_refs: usize,
    pub tracking_branches: Vec<String>,
    pub address: Option<String>,
    pub exact_address: Option<String>,
    pub address_count: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: ObjectId,
    pub parents: Vec<ObjectId>,
    pub author: String,
    pub author_email: String,
    pub authored_at: String,
    pub committer: String,
    pub committer_email: String,
    pub committed_at: String,
    pub summary: String,
    pub body: String,
    pub trailers: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryCursor {
    pub tip: ObjectId,
    pub offset: usize,
    pub boundary: ObjectId,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryPage {
    pub commits: Arc<[Commit]>,
    pub offset: usize,
    pub next: Option<HistoryCursor>,
    pub local_only: Arc<std::collections::HashSet<ObjectId>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonRange {
    pub head: ObjectId,
    pub branch: String,
    pub base: ObjectId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonSide {
    Ahead,
    Behind,
}

pub struct BranchComparison {
    pub ahead: (u64, HistoryPage),
    pub behind: (u64, HistoryPage),
}

impl BranchComparison {
    pub fn side(&self, side: ComparisonSide) -> &(u64, HistoryPage) {
        match side {
            ComparisonSide::Ahead => &self.ahead,
            ComparisonSide::Behind => &self.behind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inspection {
    pub stashes: Vec<crate::StashEntry>,
    pub worktree: Worktree,
    pub status: Status,
    pub refs: Vec<Reference>,
    pub history: HistoryPage,
    pub history_error: Option<String>,
    pub recent_branches: Vec<String>,
    pub operation: Option<OperationDetails>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<ObjectId>,
    pub main: bool,
    pub current: bool,
    pub locked: bool,
    pub available: bool,
}

pub struct CreateWorktree {
    pub path: PathBuf,
    pub branch: String,
    pub base: ObjectId,
}

pub enum WorktreeEdit {
    Move(PathBuf),
    Remove,
}

pub enum WorktreeEditResult {
    Moved(Option<Registration>),
    Removed(Option<crate::RepositoryId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationKind {
    IndexRecovery,
    NativeRecord,
    RecursivePull,
    Merge,
    SquashMerge,
    Rebase,
    ApplyMailbox,
    CherryPick,
    Revert,
    Sequence,
    Bisect,
    Unidentified,
}

impl OperationKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::IndexRecovery => crate::INDEX_RECOVERY,
            Self::NativeRecord => "Interrupted operation record",
            Self::RecursivePull => "Recursive pull",
            Self::Merge => "Merge",
            Self::SquashMerge => "Squash merge",
            Self::Rebase => "Rebase",
            Self::ApplyMailbox => "Mailbox apply",
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
            Self::Sequence => "Git sequence",
            Self::Bisect => "Bisect",
            Self::Unidentified => "Git operation",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationPhase {
    InProgress,
    Conflicts,
    AwaitingContinuation,
    Uncertain,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationDetails {
    pub kind: OperationKind,
    pub phase: OperationPhase,
    pub conflicts: usize,
    pub original_head: Option<ObjectId>,
    pub onto: Option<ObjectId>,
    pub commits: Vec<ObjectId>,
    pub progress: Option<(u32, u32)>,
    pub native_actions: bool,
    pub abort_available: bool,
    pub skip_available: bool,
    pub records: Option<NativeOperationRecords>,
    pub recursive_pull: Option<Vec<u8>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeOperationRecords {
    pub merge: Option<Vec<u8>>,
    pub squash: Option<Vec<u8>>,
    pub replay: Option<Vec<u8>>,
}
