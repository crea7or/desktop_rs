mod graph;
mod local;
pub use local::NestedIdentity;
mod parse;
mod remotes;
mod review;

use desktop_core::{
    BranchComparison, CancelToken, Change, CommandOutput, CommandSpec, Commit, ComparisonRange,
    ComparisonSide, HistoryCursor, HistoryPage, Inspection, ObjectFormat, ObjectId, ProcessError,
    ProcessExecutor, Reference, Worktree,
};
use std::{
    collections::HashSet,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

const HISTORY_LIMIT: usize = 100;
/// What `parse::commits` reads.
const COMMIT_FORMAT: &str = "--format=tformat:%H%x00%P%x00%an%x00%ae%x00%aI%x00%cn%x00%ce%x00%cI%x00%s%x00%b%x00%(trailers:only,unfold,key_value_separator=%x3a%x20)";

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Missing,
    NotRepository,
    Bare,
    OutsideWorktree,
    Cancelled,
    Timeout(&'static str),
    Unavailable,
    Busy,
    Spawn(&'static str),
    ProcessIo(&'static str),
    Incompatible,
    ChangedWhileReading,
    StaleHistoryCursor,
    ComparisonChanged,
    ShallowComparison,
    RegistrationChanged,
    ShallowBoundary,
    Git(&'static str, Option<i32>),
    Malformed(&'static str),
    OutputLimit(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("The repository folder could not be found."),
            Self::NotRepository => {
                f.write_str("Choose a Git working folder or a subfolder within it.")
            }
            Self::Bare => {
                f.write_str("This is a bare Git repository. Choose a working tree instead.")
            }
            Self::OutsideWorktree => f.write_str("Choose a folder inside the Git working tree."),
            Self::Cancelled => f.write_str("The Git read was cancelled."),
            Self::Timeout(action) => write!(f, "Git timed out while reading {action}."),
            Self::Unavailable => f.write_str(
                "Git could not start. Check the configured executable and folder access.",
            ),
            Self::Busy => {
                f.write_str("The repository is busy. Wait for the current Git action to finish.")
            }
            Self::Spawn(action) => write!(
                f,
                "Git could not start for {action}. Check the executable and folder access."
            ),
            Self::ProcessIo(action) => write!(
                f,
                "The Git process for {action} could not be managed. Refresh to retry."
            ),
            Self::Incompatible => f.write_str("Git 2.48 or newer is required for this preview."),
            Self::ChangedWhileReading => {
                f.write_str("HEAD changed during inspection. Refresh the repository to retry.")
            }
            Self::StaleHistoryCursor => f.write_str("The previous history page changed."),
            Self::ComparisonChanged => f.write_str("HEAD or the comparison branch changed."),
            Self::ShallowComparison => {
                f.write_str("Branch comparison requires history outside this shallow checkout.")
            }
            Self::RegistrationChanged => f.write_str(
                "This folder points to different Git metadata from its saved registration.",
            ),
            Self::ShallowBoundary => {
                f.write_str("The parent of this shallow-boundary commit is unavailable locally.")
            }
            Self::Git(action, status) => write!(
                f,
                "Git could not read {action} (exit {}). Check repository access and verify it in Git before retrying.",
                status.map_or("unknown".into(), |code| code.to_string())
            ),
            Self::Malformed(action) => write!(f, "Git returned an unsupported {action} record."),
            Self::OutputLimit(action) => write!(
                f,
                "The Git {action} output exceeds the preview's read limit."
            ),
        }
    }
}

impl std::error::Error for Error {}

/// Keeps the kind when an error crosses the service boundary; the text is the same.
impl From<Error> for desktop_core::ServiceError {
    fn from(error: Error) -> Self {
        use desktop_core::ServiceErrorKind as Kind;
        let kind = match error {
            Error::Busy => Kind::Busy,
            Error::Cancelled => Kind::Cancelled,
            Error::ChangedWhileReading
            | Error::StaleHistoryCursor
            | Error::ComparisonChanged
            | Error::RegistrationChanged => Kind::Changed,
            Error::Missing | Error::NotRepository => Kind::Missing,
            Error::Unavailable | Error::Spawn(_) | Error::Incompatible => Kind::Unavailable,
            _ => Kind::Failed,
        };
        Self::new(kind, error.to_string())
    }
}

type SystemProxy = fn(&str) -> Result<Option<String>, String>;

pub struct Git {
    executable: PathBuf,
    /// Directories put first on the child's `PATH`, as Git's launcher would.
    search_path: Vec<PathBuf>,
    process: Arc<dyn ProcessExecutor>,
    proxy: Option<SystemProxy>,
    credentials: Option<desktop_core::BindCredentials>,
}

pub struct ToolInfo {
    pub version: String,
    pub lfs_available: bool,
}

impl Git {
    fn indexed_regular_blob(
        &self,
        worktree: &Worktree,
        path: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<(bool, ObjectId)>, Error> {
        let args = ["ls-files", "--stage", "-z", "--"]
            .into_iter()
            .map(OsString::from)
            .chain([path.as_os_str().into()]);
        let output = self.output_with_args(&worktree.root, "index entry", args, None, cancel)?;
        if !output.status.success() {
            return Err(Error::Git("index entry", output.status.code()));
        }
        if output.stdout.is_empty() {
            return Ok(None);
        }
        let mut records = output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty());
        let record = records.next().ok_or(Error::Malformed("index entry"))?;
        if records.next().is_some() {
            return Err(Error::Malformed("index entry"));
        }
        let end = record
            .iter()
            .position(|byte| *byte == b'\t')
            .ok_or(Error::Malformed("index entry"))?;
        if &record[end + 1..] != path.as_os_str().as_encoded_bytes() {
            return Ok(None);
        }
        let mut fields = record[..end].split(|byte| *byte == b' ');
        let mode = fields.next();
        let id = fields
            .next()
            .and_then(|value| ObjectId::parse(value, worktree.object_format))
            .ok_or(Error::Malformed("index object"))?;
        if !matches!(mode, Some(b"100644" | b"100755")) || fields.next() != Some(b"0") {
            return Ok(None);
        }
        Ok(Some((mode == Some(b"100755"), id)))
    }

    pub fn new(executable: PathBuf, process: Arc<dyn ProcessExecutor>) -> Self {
        Self {
            executable,
            search_path: Vec::new(),
            process,
            proxy: None,
            credentials: None,
        }
    }

    /// Puts these directories first on every Git child's `PATH` (see
    /// `desktop_platform::GitExecutable::search_path`).
    pub fn with_search_path(mut self, search_path: Vec<PathBuf>) -> Self {
        self.search_path = search_path;
        self
    }

    /// The child's `PATH`, when a search path leads it.
    fn child_path(&self) -> Option<(OsString, OsString)> {
        if self.search_path.is_empty() {
            return None;
        }
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        let path = std::env::join_paths(
            self.search_path
                .iter()
                .cloned()
                .chain(std::env::split_paths(&inherited)),
        )
        .ok()?;
        Some(("PATH".into(), path))
    }

    pub fn with_system_proxy(mut self, proxy: SystemProxy) -> Self {
        self.proxy = Some(proxy);
        self
    }

    pub fn with_credential_broker(mut self, bind: desktop_core::BindCredentials) -> Self {
        self.credentials = Some(bind);
        self
    }

    pub fn verify(&self) -> Result<ToolInfo, Error> {
        let cancel = CancelToken::default();
        let directory = self.executable.parent().ok_or(Error::Unavailable)?;
        // The LFS check runs beside the version check: both sit on the path to the window.
        let (bytes, lfs_available) = std::thread::scope(|scope| {
            let lfs = scope.spawn(|| {
                self.read(directory, "LFS version", &["lfs", "version"], &cancel)
                    .is_ok_and(|output| output.starts_with(b"git-lfs/"))
            });
            let bytes = self.read(directory, "version", &["--version"], &cancel);
            (bytes, lfs.join().unwrap_or(false))
        });
        let bytes = bytes?;
        let version = parse::text(parse::one_line(&bytes, "version")?);
        let numbers = version
            .strip_prefix("git version ")
            .ok_or(Error::Incompatible)?;
        let mut components = numbers.split('.');
        let major = components
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or(Error::Incompatible)?;
        let minor = components
            .next()
            .and_then(|n| n.parse::<u32>().ok())
            .ok_or(Error::Incompatible)?;
        if (major, minor) < (2, 48) {
            return Err(Error::Incompatible);
        }
        Ok(ToolInfo {
            version,
            lfs_available,
        })
    }

    /// The global author identity, `user.name` and `user.email` in the user's global Git
    /// configuration, as Desktop's Configure Git step shows it. Unset values are empty.
    pub fn global_identity(&self, cancel: &CancelToken) -> Result<(String, String), Error> {
        let directory = self.executable.parent().ok_or(Error::Unavailable)?;
        let read = |key: &str| -> Result<String, Error> {
            let output = self.output(
                directory,
                "global identity",
                &["config", "--global", "--get", "--", key],
                cancel,
            )?;
            match output.status.code() {
                Some(0) => Ok(parse::text(output.stdout.trim_ascii())),
                // Git exits with 1 when the key is not set.
                Some(1) => Ok(String::new()),
                code => Err(Error::Git("global identity", code)),
            }
        };
        Ok((read("user.name")?, read("user.email")?))
    }

    /// Saves the global author identity, as Desktop's Configure Git step does.
    pub fn set_global_identity(
        &self,
        name: &str,
        email: &str,
        cancel: &CancelToken,
    ) -> Result<(), String> {
        local::validate_identity(name, email)?;
        let directory = self
            .executable
            .parent()
            .ok_or("Git is unavailable.")?
            .to_owned();
        for (key, value) in [("user.name", name), ("user.email", email)] {
            let output = self
                .output(
                    &directory,
                    "global identity",
                    &["config", "--global", "--", key, value],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if !output.status.success() {
                return Err(format!(
                    "Git could not save {key} in the global configuration. {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
        }
        Ok(())
    }

    pub fn discover(&self, directory: &Path, cancel: &CancelToken) -> Result<Worktree, Error> {
        let directory = physical_path(directory)?;
        if !directory.is_dir() {
            return Err(Error::NotRepository);
        }
        // Every read discovers its worktree, twice: one process answers all of it for a
        // working tree. Anything else takes the step-by-step path, which tells the cases apart.
        match self.discover_worktree(&directory, cancel)? {
            Some(worktree) => Ok(worktree),
            None => self.discover_stepwise(&directory, cancel),
        }
    }

    fn discover_stepwise(&self, directory: &Path, cancel: &CancelToken) -> Result<Worktree, Error> {
        let bare = self.output(
            directory,
            "repository layout",
            &["rev-parse", "--is-bare-repository"],
            cancel,
        )?;
        if !bare.status.success() {
            return Err(
                if bare
                    .stderr
                    .windows(b"not a git repository".len())
                    .any(|part| part == b"not a git repository")
                {
                    Error::NotRepository
                } else {
                    Error::Git("repository layout", bare.status.code())
                },
            );
        }
        match parse::one_line(&bare.stdout, "repository layout")? {
            b"true" => return Err(Error::Bare),
            b"false" => {}
            _ => return Err(Error::Malformed("repository layout")),
        }
        if !self.flag(directory, "--is-inside-work-tree", cancel)? {
            return Err(Error::OutsideWorktree);
        }
        let root = self.git_path(directory, "--show-toplevel", cancel)?;
        let git_dir = self.git_path(&root, "--absolute-git-dir", cancel)?;
        let common_dir = self.git_path(&root, "--git-common-dir", cancel)?;
        let format = self.read(
            &root,
            "object format",
            &["rev-parse", "--show-object-format"],
            cancel,
        )?;
        let object_format = match parse::one_line(&format, "object format")? {
            b"sha1" => ObjectFormat::Sha1,
            b"sha256" => ObjectFormat::Sha256,
            _ => return Err(Error::Malformed("object format")),
        };
        let shallow = self.flag(&root, "--is-shallow-repository", cancel)?;
        Ok(Worktree {
            root,
            git_dir,
            common_dir,
            object_format,
            shallow,
        })
    }

    pub fn inspect(&self, worktree: Worktree, cancel: &CancelToken) -> Result<Inspection, Error> {
        let root = &worktree.root;
        let status = self.status(&worktree, cancel)?;
        let refs = self.refs(&worktree, cancel)?;
        let mut history_error = None;
        let history = if let Some(head) = &status.head {
            match self.read_history(&worktree, head, None, None, cancel) {
                Ok(mut page) => {
                    self.mark_local(
                        &worktree,
                        &refs,
                        status.branch.as_deref(),
                        &mut page,
                        cancel,
                    );
                    page
                }
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(error) => {
                    history_error = Some(error.to_string());
                    HistoryPage::default()
                }
            }
        } else {
            HistoryPage::default()
        };
        let recent_branches = if status.head.is_some() {
            self.recent_branches(&worktree, &refs, cancel)
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let stashes = self.stashes(&worktree, cancel).unwrap_or_default();
        self.expect_head(root, status.head.as_ref(), cancel)?;
        let operation = local::inspect_with_records(&worktree, &status);
        Ok(Inspection {
            stashes,
            worktree,
            status,
            refs,
            history,
            history_error,
            recent_branches,
            operation,
        })
    }

    pub fn status(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<desktop_core::Status, Error> {
        let output = self.read_output(
            &worktree.root,
            "status",
            &[
                "status",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "--branch",
                "--ahead-behind",
                "--porcelain=2",
                "-z",
            ],
            cancel,
        )?;
        parse::status(
            output.nul_records().ok_or(Error::Malformed("status"))?,
            worktree.object_format,
        )
    }

    fn refs(&self, worktree: &Worktree, cancel: &CancelToken) -> Result<Vec<Reference>, Error> {
        self.refs_under(
            worktree,
            &["refs/heads", "refs/remotes", "refs/tags"],
            cancel,
        )
    }

    fn refs_under(
        &self,
        worktree: &Worktree,
        prefixes: &[&str],
        cancel: &CancelToken,
    ) -> Result<Vec<Reference>, Error> {
        let mut args = vec![
            "for-each-ref",
            "--sort=refname",
            "--format=%(refname)%00%(objectname)%00%(upstream)%00%(worktreepath)%00%(symref)%00%(objecttype)%00%(*objecttype)%00%(*objectname)%00%(committerdate:unix)%00",
        ];
        args.extend(prefixes);
        parse::refs(
            &self.read(&worktree.root, "refs", &args, cancel)?,
            worktree.object_format,
        )
    }

    fn recent_branches(
        &self,
        worktree: &Worktree,
        refs: &[Reference],
        cancel: &CancelToken,
    ) -> Result<Vec<String>, Error> {
        let output = self.read(
            &worktree.root,
            "recent branches",
            &[
                "reflog",
                "show",
                "--no-decorate",
                "--no-show-signature",
                "--max-count=200",
                "-z",
                "--format=tformat:%gs",
                "HEAD",
                "--",
            ],
            cancel,
        )?;
        let branches: HashSet<_> = refs
            .iter()
            .filter_map(|reference| reference.name.strip_prefix("refs/heads/"))
            .collect();
        let mut seen = HashSet::new();
        Ok(output
            .split(|byte| *byte == 0)
            .filter_map(|record| {
                let (_, branch) =
                    std::str::from_utf8(record.strip_prefix(b"checkout: moving from ")?)
                        .ok()?
                        .rsplit_once(" to ")?;
                (branches.contains(branch) && seen.insert(branch))
                    .then(|| format!("refs/heads/{branch}"))
            })
            .take(10)
            .collect())
    }

    fn mark_local(
        &self,
        worktree: &Worktree,
        refs: &[Reference],
        branch: Option<&str>,
        page: &mut HistoryPage,
        cancel: &CancelToken,
    ) {
        let Some(branch) = branch else { return };
        if worktree.shallow || page.commits.is_empty() {
            return;
        }
        let local = format!("refs/heads/{branch}");
        let excluded = if let Some(upstream) = refs
            .iter()
            .find(|reference| reference.name == local)
            .and_then(|reference| reference.upstream.as_ref())
        {
            let Some(reference) = refs.iter().find(|reference| &reference.name == upstream) else {
                return;
            };
            vec![&reference.object]
        } else {
            refs.iter()
                .filter(|reference| {
                    reference.name.starts_with("refs/remotes/")
                        && reference.symbolic_target.is_none()
                })
                .map(|reference| &reference.object)
                .collect()
        };
        if excluded.is_empty() {
            page.local_only = page
                .commits
                .iter()
                .map(|commit| commit.id.clone())
                .collect::<HashSet<_>>()
                .into();
            return;
        }
        let mut input = Vec::new();
        for commit in page.commits.iter() {
            input.extend_from_slice(commit.id.as_str().as_bytes());
            input.push(b'\n');
        }
        for id in excluded {
            input.push(b'^');
            input.extend_from_slice(id.as_str().as_bytes());
            input.push(b'\n');
        }
        if let Ok(output) = self.output_with_input(
            &worktree.root,
            "local commits",
            &["rev-list", "--stdin", "--"],
            Some(input),
            cancel,
        ) && output.status.success()
            && output.stderr.is_empty()
        {
            let candidates: HashSet<&[u8]> = page
                .commits
                .iter()
                .map(|commit| commit.id.as_str().as_bytes())
                .collect();
            page.local_only = output
                .stdout
                .split(|byte| *byte == b'\n')
                .filter(|line| candidates.contains(line))
                .filter_map(|line| ObjectId::parse(line, worktree.object_format))
                .collect::<HashSet<_>>()
                .into();
        }
    }

    fn mark_current_branch_local(
        &self,
        worktree: &Worktree,
        page: &mut HistoryPage,
        cancel: &CancelToken,
    ) {
        if let Ok(branch) = self.read(
            &worktree.root,
            "current branch",
            &["symbolic-ref", "--quiet", "HEAD"],
            cancel,
        ) && let Ok(branch) = parse::one_line(&branch, "current branch")
            && let Some(branch) = branch.strip_prefix(b"refs/heads/")
            && let Ok(refs) = self.refs(worktree, cancel)
        {
            self.mark_local(
                worktree,
                &refs,
                std::str::from_utf8(branch).ok(),
                page,
                cancel,
            );
        }
    }

    pub fn main_worktree(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<Option<PathBuf>, Error> {
        if worktree.git_dir == worktree.common_dir {
            return Ok(None);
        }
        let output = self.read(
            &worktree.root,
            "worktree list",
            &["worktree", "list", "--porcelain", "-z"],
            cancel,
        )?;
        Self::main_worktree_path(&output)
    }

    pub fn linked_main_from_git_dir(
        &self,
        git_dir: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<(PathBuf, PathBuf)>, Error> {
        let common = self.read(
            git_dir,
            "linked worktree layout",
            &[
                "--git-dir=.",
                "rev-parse",
                "--path-format=absolute",
                "--git-common-dir",
            ],
            cancel,
        )?;
        let common = decode_path(parse::one_line(&common, "linked worktree layout")?)?;
        if !common.is_absolute() {
            return Err(Error::Malformed("linked worktree layout"));
        }
        let common = physical_path(&common)?;
        if common == git_dir {
            return Ok(None);
        }
        let output = self.read(
            git_dir,
            "worktree list",
            &["--git-dir=.", "worktree", "list", "--porcelain", "-z"],
            cancel,
        )?;
        Ok(Self::main_worktree_path(&output)?.map(|path| (path, common)))
    }

    fn main_worktree_path(output: &[u8]) -> Result<Option<PathBuf>, Error> {
        let mut fields = output.split(|byte| *byte == 0);
        let path = fields
            .next()
            .and_then(|entry| entry.strip_prefix(b"worktree "))
            .ok_or(Error::Malformed("worktree list"))?;
        if fields
            .take_while(|field| !field.is_empty())
            .any(|field| field == b"bare")
        {
            return Ok(None);
        }
        let path = decode_path(path)?;
        if !path.is_absolute() {
            return Err(Error::Malformed("worktree list"));
        }
        Ok(Some(path))
    }

    pub fn history_page(
        &self,
        worktree: &Worktree,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, Error> {
        self.expect_head(&worktree.root, Some(&cursor.tip), cancel)?;
        let mut page = self.read_history(worktree, &cursor.tip, None, Some(cursor), cancel)?;
        self.mark_current_branch_local(worktree, &mut page, cancel);
        self.expect_head(&worktree.root, Some(&cursor.tip), cancel)?;
        Ok(page)
    }

    pub fn compare(
        &self,
        worktree: &Worktree,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<BranchComparison, Error> {
        self.expect_comparison(worktree, range, cancel)?;
        let symmetric_range = format!("{}...{}", range.head.as_str(), range.base.as_str());
        let output = self.read(
            &worktree.root,
            "branch divergence",
            &[
                "rev-list",
                "--left-right",
                "--count",
                &symmetric_range,
                "--",
            ],
            cancel,
        )?;
        let malformed = Error::Malformed("branch divergence");
        let counts = std::str::from_utf8(parse::one_line(&output, "branch divergence")?)
            .ok()
            .and_then(|line| line.split_once('\t'))
            .and_then(|(ahead, behind)| Some((ahead.parse().ok()?, behind.parse().ok()?)))
            .ok_or(malformed)?;
        let mut ahead =
            self.read_history(worktree, &range.head, Some(&range.base), None, cancel)?;
        self.mark_current_branch_local(worktree, &mut ahead, cancel);
        let behind = self.read_history(worktree, &range.base, Some(&range.head), None, cancel)?;
        self.expect_comparison(worktree, range, cancel)?;
        Ok(BranchComparison {
            ahead: (counts.0, ahead),
            behind: (counts.1, behind),
        })
    }

    pub fn comparison_page(
        &self,
        worktree: &Worktree,
        range: &ComparisonRange,
        side: ComparisonSide,
        cursor: &HistoryCursor,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, Error> {
        let (tip, exclude) = match side {
            ComparisonSide::Ahead => (&range.head, &range.base),
            ComparisonSide::Behind => (&range.base, &range.head),
        };
        if &cursor.tip != tip {
            return Err(Error::StaleHistoryCursor);
        }
        self.expect_comparison(worktree, range, cancel)?;
        let mut page = self.read_history(worktree, tip, Some(exclude), Some(cursor), cancel)?;
        if side == ComparisonSide::Ahead {
            self.mark_current_branch_local(worktree, &mut page, cancel);
        }
        self.expect_comparison(worktree, range, cancel)?;
        Ok(page)
    }

    pub fn compare_pull_paths(
        &self,
        worktree: &Worktree,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<(BranchComparison, Vec<Change>), Error> {
        let comparison = self.compare(worktree, range, cancel)?;
        let output = self.read(
            &worktree.root,
            "pull request merge base",
            &[
                "merge-base",
                "--all",
                range.base.as_str(),
                range.head.as_str(),
            ],
            cancel,
        )?;
        let base = parse::one_line(&output, "pull request merge base")?;
        let base = ObjectId::parse(base, worktree.object_format)
            .ok_or(Error::Malformed("pull request merge base"))?;
        let (files, _) =
            self.changed_paths_for_revisions(worktree, [(&range.head, Some(&base))], cancel)?;
        self.expect_comparison(worktree, range, cancel)?;
        Ok((comparison, files))
    }

    fn expect_comparison(
        &self,
        worktree: &Worktree,
        range: &ComparisonRange,
        cancel: &CancelToken,
    ) -> Result<(), Error> {
        if worktree.shallow {
            return Err(Error::ShallowComparison);
        }
        self.expect_head(&worktree.root, Some(&range.head), cancel)?;
        let base = self.output(
            &worktree.root,
            "comparison branch",
            &["show-ref", "--verify", "--hash", "--", &range.branch],
            cancel,
        )?;
        if !base.status.success()
            || parse::one_line(&base.stdout, "comparison branch")? != range.base.as_str().as_bytes()
        {
            return Err(Error::ComparisonChanged);
        }
        Ok(())
    }

    fn read_history(
        &self,
        worktree: &Worktree,
        head: &ObjectId,
        exclude: Option<&ObjectId>,
        cursor: Option<&HistoryCursor>,
        cancel: &CancelToken,
    ) -> Result<HistoryPage, Error> {
        let offset = cursor.map_or(0, |cursor| cursor.offset);
        let overlap = usize::from(cursor.is_some());
        let skip = offset
            .checked_sub(overlap)
            .ok_or(Error::StaleHistoryCursor)?;
        let limit = format!("--max-count={}", HISTORY_LIMIT + 1 + overlap);
        let skip = format!("--skip={skip}");
        // Git's default order (newest commit date first), as Desktop's `git log` uses; not
        // `--topo-order`, which lists a whole side branch before newer mainline commits.
        let mut args = vec![
            "log",
            "--no-decorate",
            "--no-show-signature",
            "--encoding=UTF-8",
            "-z",
            &limit,
            &skip,
            COMMIT_FORMAT,
            "--end-of-options",
            head.as_str(),
        ];
        let exclusion = exclude.map(|id| format!("^{}", id.as_str()));
        args.extend(exclusion.as_deref());
        args.push("--");
        let output = self.read_output(&worktree.root, "history", &args, cancel)?;
        let mut commits = parse::commits(
            output.nul_records().ok_or(Error::Malformed("history"))?,
            worktree.object_format,
        )?;
        if let Some(cursor) = cursor {
            if commits.len() <= overlap
                || commits
                    .first()
                    .is_none_or(|commit| commit.id != cursor.boundary)
            {
                return Err(Error::StaleHistoryCursor);
            }
            commits.remove(0);
        }
        let has_next = commits.len() > HISTORY_LIMIT;
        commits.truncate(HISTORY_LIMIT);
        let next = commits
            .last()
            .filter(|_| has_next)
            .map(|last| HistoryCursor {
                tip: head.clone(),
                offset: offset + commits.len(),
                boundary: last.id.clone(),
            });
        Ok(HistoryPage {
            commits: commits.into(),
            offset,
            next,
            local_only: Arc::default(),
        })
    }

    fn expect_head(
        &self,
        root: &Path,
        expected: Option<&ObjectId>,
        cancel: &CancelToken,
    ) -> Result<(), Error> {
        let tip = self.output(
            root,
            "HEAD",
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            cancel,
        )?;
        let coherent = match expected {
            Some(head) => {
                tip.status.success()
                    && parse::one_line(&tip.stdout, "HEAD")? == head.as_str().as_bytes()
            }
            None => tip.status.code() == Some(1),
        };
        if coherent {
            Ok(())
        } else {
            Err(Error::ChangedWhileReading)
        }
    }

    pub fn changed_paths(
        &self,
        worktree: &Worktree,
        commit: &Commit,
        cancel: &CancelToken,
    ) -> Result<Vec<Change>, Error> {
        self.changed_paths_for_commits(worktree, std::slice::from_ref(commit), cancel)
    }

    pub fn changed_paths_for_commits(
        &self,
        worktree: &Worktree,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<Vec<Change>, Error> {
        self.changed_paths_and_lines(worktree, commits, cancel)
            .map(|(changes, _)| changes)
    }

    /// The commits' changed paths and the lines they add and delete, from one `diff-tree`.
    pub fn changed_paths_and_lines(
        &self,
        worktree: &Worktree,
        commits: &[Commit],
        cancel: &CancelToken,
    ) -> Result<(Vec<Change>, (u64, u64)), Error> {
        self.changed_paths_for_revisions(
            worktree,
            commits
                .iter()
                .map(|commit| (&commit.id, commit.parents.first())),
            cancel,
        )
    }

    fn changed_paths_for_revisions<'a>(
        &self,
        worktree: &Worktree,
        revisions: impl IntoIterator<Item = (&'a ObjectId, Option<&'a ObjectId>)>,
        cancel: &CancelToken,
    ) -> Result<(Vec<Change>, (u64, u64)), Error> {
        let mut input = Vec::new();
        for (commit, parent) in revisions {
            input.extend_from_slice(commit.as_str().as_bytes());
            if let Some(parent) = parent {
                input.push(b' ');
                input.extend_from_slice(parent.as_str().as_bytes());
            } else if worktree.shallow {
                return Err(Error::ShallowBoundary);
            }
            input.push(b'\n');
        }
        let args = [
            "diff-tree",
            "--stdin",
            "--root",
            "--no-commit-id",
            // `--raw`, not `--name-status`, which would turn `--numstat` off.
            "--raw",
            "--numstat",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "-r",
            "-z",
            "--",
        ];
        let output =
            self.output_with_input(&worktree.root, "commit paths", &args, Some(input), cancel)?;
        if !output.status.success() || !output.stderr.is_empty() {
            return Err(Error::Git("commit paths", output.status.code()));
        }
        let mut paths = std::collections::HashSet::new();
        let (mut changes, lines) = parse::commit_paths(
            output
                .nul_records()
                .ok_or(Error::Malformed("commit paths"))?,
        )?;
        changes.retain(|change| paths.insert(change.path.clone()));
        changes.sort_by(|left, right| left.path.bytes().cmp(right.path.bytes()));
        Ok((changes, lines))
    }

    /// Discovers a working tree with one `rev-parse`, or `None` when the directory is not plainly
    /// inside one (bare, inside the Git directory, not a repository) or the answer is unexpected.
    fn discover_worktree(
        &self,
        directory: &Path,
        cancel: &CancelToken,
    ) -> Result<Option<Worktree>, Error> {
        let output = self.output(
            directory,
            "repository layout",
            &[
                "rev-parse",
                "--is-bare-repository",
                "--is-inside-work-tree",
                "--is-shallow-repository",
                "--show-object-format",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ],
            cancel,
        )?;
        if !output.status.success() {
            return Ok(None);
        }
        let Some(body) = output.stdout.strip_suffix(b"\n") else {
            return Ok(None);
        };
        let lines: Vec<&[u8]> = body.split(|byte| *byte == b'\n').collect();
        let [
            b"false",
            b"true",
            shallow,
            format,
            root,
            git_dir,
            common_dir,
        ] = lines[..]
        else {
            return Ok(None);
        };
        let shallow = match shallow {
            b"true" => true,
            b"false" => false,
            _ => return Ok(None),
        };
        let object_format = match format {
            b"sha1" => ObjectFormat::Sha1,
            b"sha256" => ObjectFormat::Sha256,
            _ => return Ok(None),
        };
        let path = |bytes: &[u8]| -> Result<Option<PathBuf>, Error> {
            if bytes.is_empty() {
                return Ok(None);
            }
            let path = decode_path(bytes)?;
            if !path.is_absolute() {
                return Ok(None);
            }
            physical_path(&path).map(Some)
        };
        let (Some(root), Some(git_dir), Some(common_dir)) =
            (path(root)?, path(git_dir)?, path(common_dir)?)
        else {
            return Ok(None);
        };
        Ok(Some(Worktree {
            root,
            git_dir,
            common_dir,
            object_format,
            shallow,
        }))
    }

    fn flag(&self, root: &Path, option: &str, cancel: &CancelToken) -> Result<bool, Error> {
        let bytes = self.read(root, "repository layout", &["rev-parse", option], cancel)?;
        match parse::one_line(&bytes, "repository layout")? {
            b"true" => Ok(true),
            b"false" => Ok(false),
            _ => Err(Error::Malformed("repository layout")),
        }
    }

    fn git_path(&self, root: &Path, option: &str, cancel: &CancelToken) -> Result<PathBuf, Error> {
        let bytes = self.read(
            root,
            "repository path",
            &["rev-parse", "--path-format=absolute", option],
            cancel,
        )?;
        let path = decode_path(parse::one_line(&bytes, "repository path")?)?;
        if !path.is_absolute() {
            return Err(Error::Malformed("repository path"));
        }
        physical_path(&path)
    }

    fn read(
        &self,
        directory: &Path,
        operation: &'static str,
        args: &[&str],
        cancel: &CancelToken,
    ) -> Result<Vec<u8>, Error> {
        Ok(self.read_output(directory, operation, args, cancel)?.stdout)
    }

    fn read_output(
        &self,
        directory: &Path,
        operation: &'static str,
        args: &[&str],
        cancel: &CancelToken,
    ) -> Result<CommandOutput, Error> {
        let output = self.output(directory, operation, args, cancel)?;
        if !output.status.success() {
            return Err(Error::Git(operation, output.status.code()));
        }
        Ok(output)
    }

    fn output(
        &self,
        directory: &Path,
        operation: &'static str,
        args: &[&str],
        cancel: &CancelToken,
    ) -> Result<CommandOutput, Error> {
        self.output_with_input(directory, operation, args, None, cancel)
    }

    fn output_with_input(
        &self,
        directory: &Path,
        operation: &'static str,
        args: &[&str],
        stdin: Option<Vec<u8>>,
        cancel: &CancelToken,
    ) -> Result<CommandOutput, Error> {
        self.output_with_args(
            directory,
            operation,
            args.iter().map(OsString::from),
            stdin,
            cancel,
        )
    }

    fn output_with_args(
        &self,
        directory: &Path,
        operation: &'static str,
        args: impl IntoIterator<Item = OsString>,
        stdin: Option<Vec<u8>>,
        cancel: &CancelToken,
    ) -> Result<CommandOutput, Error> {
        self.execute(directory, operation, args, stdin, |spec| {
            self.process.run(spec, cancel)
        })
    }

    fn execute(
        &self,
        directory: &Path,
        operation: &'static str,
        args: impl IntoIterator<Item = OsString>,
        stdin: Option<Vec<u8>>,
        run: impl FnOnce(&CommandSpec) -> Result<CommandOutput, ProcessError>,
    ) -> Result<CommandOutput, Error> {
        let arguments = [
            "--no-pager",
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
        ]
        .into_iter()
        .map(OsString::from)
        .chain(args)
        .collect();
        let environment = [
            ("LC_ALL", "C"),
            ("GIT_TERMINAL_PROMPT", "0"),
            ("GIT_NO_LAZY_FETCH", "1"),
            ("GIT_ALLOW_PROTOCOL", ""),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value.into()))
        .chain(self.child_path())
        .collect();
        let spec = CommandSpec {
            program: self.executable.clone(),
            directory: directory.into(),
            arguments,
            stdin,
            environment,
            strip_environment_prefix: "GIT_",
            timeout: if matches!(operation, "version" | "LFS version") {
                Duration::from_secs(5)
            } else {
                Duration::from_secs(15)
            },
            output_limit: match operation {
                "file diff" => 1024 * 1024,
                "large file diff" | "image blob" => desktop_core::diff::MAX_BYTES,
                _ => 32 * 1024 * 1024,
            },
            diagnostic_limit: 32 * 1024,
            nul_output: matches!(
                operation,
                "status" | "history" | "commit paths" | "remote configuration"
            ),
        };
        let started = std::time::Instant::now();
        let result = run(&spec);
        let bytes = result.as_ref().map_or(0, |output| output.stdout.len());
        if std::env::var_os("DESKTOP_NATIVE_GIT_TIMINGS").is_some() {
            eprintln!(
                "git read {operation}: {} ms, {bytes} stdout bytes, cancelled={}",
                started.elapsed().as_millis(),
                matches!(result, Err(ProcessError::Cancelled))
            );
        }
        result.map_err(|error| match error {
            ProcessError::Cancelled => Error::Cancelled,
            ProcessError::Timeout => Error::Timeout(operation),
            ProcessError::OutputLimit => Error::OutputLimit(operation),
            ProcessError::Spawn(_) => Error::Spawn(operation),
            ProcessError::Io(_) => Error::ProcessIo(operation),
        })
    }
}

fn physical_path(path: &Path) -> Result<PathBuf, Error> {
    fs::canonicalize(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Error::Missing,
        _ => Error::Unavailable,
    })
}

#[cfg(unix)]
fn decode_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::OsStr::from_bytes(bytes).into())
}

#[cfg(windows)]
fn decode_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    std::str::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|_| Error::Malformed("repository path"))
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use desktop_platform::{NativeProcess, resolve_git};

    /// Runs Git with a scratch home, so the global configuration is a scratch file.
    struct ScratchHome(PathBuf);

    impl ProcessExecutor for ScratchHome {
        fn run(
            &self,
            spec: &CommandSpec,
            cancel: &CancelToken,
        ) -> Result<CommandOutput, ProcessError> {
            let mut environment = spec.environment.clone();
            for key in ["HOME", "USERPROFILE", "XDG_CONFIG_HOME"] {
                environment.push((key.into(), self.0.clone().into_os_string()));
            }
            let spec = CommandSpec {
                program: spec.program.clone(),
                directory: spec.directory.clone(),
                arguments: spec.arguments.clone(),
                stdin: spec.stdin.clone(),
                environment,
                strip_environment_prefix: spec.strip_environment_prefix,
                timeout: spec.timeout,
                output_limit: spec.output_limit,
                diagnostic_limit: spec.diagnostic_limit,
                nul_output: spec.nul_output,
            };
            NativeProcess.run(&spec, cancel)
        }
    }

    #[test]
    fn global_identity_reads_back_what_was_saved() {
        let home = tempfile::tempdir().unwrap();
        let executable = resolve_git(None, home.path()).unwrap();
        let git = Git::new(
            executable.path,
            Arc::new(ScratchHome(home.path().to_owned())),
        )
        .with_search_path(executable.search_path);
        let cancel = CancelToken::default();
        assert_eq!(
            git.global_identity(&cancel).unwrap(),
            (String::new(), String::new())
        );
        assert!(
            git.set_global_identity("Mona", "not an email", &cancel)
                .is_err()
        );
        git.set_global_identity("Mona Lisa", "mona@example.com", &cancel)
            .unwrap();
        assert_eq!(
            git.global_identity(&cancel).unwrap(),
            ("Mona Lisa".to_owned(), "mona@example.com".to_owned())
        );
        assert!(home.path().join(".gitconfig").is_file());
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use desktop_platform::{NativeProcess, resolve_git};
    use std::process::Command;

    /// The one-process discovery answers exactly as the step-by-step one, and leaves every case
    /// it cannot answer to it.
    #[test]
    fn one_process_discovery_matches_the_stepwise_path() {
        let scratch = tempfile::tempdir().unwrap();
        let root = physical_path(scratch.path()).unwrap();
        let executable = resolve_git(None, &root).unwrap().path;
        let cli = |directory: &Path, args: &[&str]| {
            let output = Command::new(&executable)
                .current_dir(directory)
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        let commit = [
            "-c",
            "user.name=F",
            "-c",
            "user.email=f@example.invalid",
            "-c",
        ];
        let repo = root.join("repo");
        cli(&root, &["init", "--initial-branch=main", "repo"]);
        fs::create_dir(repo.join("nested")).unwrap();
        let mut args = commit.to_vec();
        args.extend([
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "One",
        ]);
        cli(&repo, &args);
        cli(&repo, &["worktree", "add", "-b", "linked", "../linked"]);
        cli(&root, &["init", "--initial-branch=main", "module"]);
        let mut args = commit.to_vec();
        args.extend([
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Module",
        ]);
        cli(&root.join("module"), &args);
        cli(
            &repo,
            &[
                "-c",
                "protocol.file.allow=always",
                "submodule",
                "add",
                "../module",
                "module",
            ],
        );
        cli(&root, &["init", "--bare", "bare.git"]);
        fs::create_dir(root.join("plain")).unwrap();

        let git = Git::new(executable.clone(), Arc::new(NativeProcess));
        let cancel = CancelToken::default();
        for directory in [
            repo.clone(),
            repo.join("nested"),
            root.join("linked"),
            repo.join("module"),
        ] {
            let fast = git.discover_worktree(&directory, &cancel).unwrap();
            let stepwise = git.discover_stepwise(&directory, &cancel).unwrap();
            assert_eq!(fast.as_ref(), Some(&stepwise), "{}", directory.display());
        }
        for (directory, expected) in [
            (root.join("bare.git"), Error::Bare),
            (repo.join(".git"), Error::OutsideWorktree),
            (root.join("plain"), Error::NotRepository),
        ] {
            assert!(
                git.discover_worktree(&directory, &cancel)
                    .unwrap()
                    .is_none()
            );
            let error = git.discover(&directory, &cancel).unwrap_err();
            assert_eq!(
                std::mem::discriminant(&error),
                std::mem::discriminant(&expected),
                "{}: {error}",
                directory.display()
            );
        }
    }
}
