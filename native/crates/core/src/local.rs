use crate::{Change, DiffQuery, GitPath, ObjectId, Reference, Status, diff::LineId};
use std::collections::BTreeSet;
use std::path::PathBuf;

pub struct CreateRepository {
    pub path: PathBuf,
    /// The README's heading; the folder's name when empty.
    pub title: String,
    pub branch: String,
    pub existing_folder: bool,
    pub readme: bool,
    /// Desktop's Description: the README's second line when it is not empty.
    pub description: String,
    pub ignore_rules: String,
    pub license: Option<LicenseTemplate>,
    /// Desktop's `.gitattributes` and "Initial commit". Only for a new folder, whose files are
    /// all from here; the files of an existing folder are never committed unasked.
    pub initial_commit: bool,
}

pub enum LicenseTemplate {
    Mit { year: u16, holder: String },
}

pub enum ToolLaunch {
    Terminal(Option<crate::ExternalTool>),
    Copilot(Option<PathBuf>),
    Editor {
        tool: crate::ExternalTool,
        file: Option<GitPath>,
    },
}

pub struct LocalRequest {
    pub expected: Status,
    pub action: LocalAction,
}

pub enum LocalAction {
    Commit(CommitIntent),
    ApplyAssisted(crate::assisted::AssistedCommitBatch),
    ApplyConflictSuggestions(Vec<crate::ConflictSuggestion>),
    Merge(MergeReview),
    Replay(ReplayReview),
    EditHistory {
        edit: HistoryEdit,
        review: ReplayReview,
    },
    CherryPickTo {
        destination: CherryPickDestination,
        review: ReplayReview,
    },
    Rebase {
        source: Reference,
        review: ReplayReview,
    },
    ApplyPullRebase {
        source: Reference,
        review: ReplayReview,
        order: Vec<ObjectId>,
    },
    Reset(ResetReview),
    ResumeOperation(OperationStepReview),
    AcknowledgeOperation(crate::NativeOperationRecords),
    ResumeRecursivePull(Vec<u8>),
    DismissRecursivePull(Vec<u8>),
    Synchronize(crate::SyncReview),
    EditRemote(crate::RemoteEditReview),
    ChangeRemoteRef(crate::RemoteRefReview),
    CheckoutTracking(crate::Reference),
    CheckoutPullRequest(crate::PullCheckout),
    SetUpstream(crate::Reference),
    SetSyncPreferences(crate::SyncPreferences),
    SetTransportTool(TransportTool),
    ConfigureLfs(LfsSetup),
    TrustSshHost(crate::SshHostReview),
    UndoCommit,
    DiscardLines(PartialSelection),
    DiscardFiles {
        paths: Vec<Change>,
        basis: Option<CommitBasis>,
        index: Option<StagedBasis>,
        source: DiscardSource,
    },
    Ignore {
        paths: Vec<GitPath>,
        scope: IgnoreScope,
    },
    CreateBranch {
        name: String,
        start: ObjectId,
    },
    SwitchBranch {
        branch: Reference,
        carry_changes: bool,
    },
    StashAndSwitch(Reference),
    RenameBranch {
        branch: Reference,
        name: String,
    },
    DeleteBranch(Reference),
    PruneGitHubBranch {
        remote: crate::GitHubRemote,
        reviewed: crate::GitHubPruneCandidate,
    },
    Detach(ObjectId),
    CreateTag {
        name: String,
        commit: ObjectId,
    },
    Stash {
        include_untracked: bool,
    },
    StashFiles {
        paths: Vec<Change>,
        basis: Option<CommitBasis>,
    },
    ApplyStash(ObjectId),
    DropStash(ObjectId),
    SetIdentity {
        name: String,
        email: String,
    },
    SetCommitIdentity(CommitIdentity),
    ClearRecovery(Vec<u8>),
    RollbackAssisted(Vec<u8>),
    ReleaseRecoveryLock(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeRelation {
    UpToDate,
    FastForward,
    Diverged,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeReview {
    pub source: Reference,
    pub head: ObjectId,
    pub base: ObjectId,
    pub relation: MergeRelation,
    pub incoming_commits: u64,
    pub overlapping_paths: usize,
    pub squash: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationStep {
    Stage(GitPath),
    Continue,
    Skip,
    Abort,
}

impl OperationStepReview {
    pub fn label(&self) -> &'static str {
        match (&self.step, self.operation.kind) {
            (OperationStep::Stage(_), _) => "Mark as resolved",
            (OperationStep::Continue, crate::OperationKind::Merge) => "Continue merge",
            (OperationStep::Continue, crate::OperationKind::SquashMerge) => "Complete squash merge",
            (OperationStep::Continue, _) => "Continue operation",
            (OperationStep::Skip, _) => "Skip current commit",
            (OperationStep::Abort, crate::OperationKind::Merge) => "Abort merge",
            (OperationStep::Abort, crate::OperationKind::SquashMerge) => "Abort squash merge",
            (OperationStep::Abort, _) => "Abort operation",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationStepReview {
    pub step: OperationStep,
    pub operation: crate::OperationDetails,
    pub index: StagedBasis,
    pub files: CommitBasis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayKind {
    CherryPick,
    Revert,
    Rebase,
}

impl ReplayKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::CherryPick => "Cherry-pick",
            Self::Revert => "Revert",
            Self::Rebase => "Rebase",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayReview {
    pub kind: ReplayKind,
    pub branch: String,
    pub head: ObjectId,
    /// The order reviewed and submitted to Git.
    pub commits: Vec<ObjectId>,
    pub rebase: Option<RebaseBasis>,
    pub history: Option<HistoryBasis>,
    pub return_to: Option<BranchPosition>,
}

impl ReplayReview {
    pub fn label(&self) -> &'static str {
        match self.history.as_ref() {
            Some(history) if history.squash.is_empty() => "Reorder",
            Some(_) => "History squash",
            None => self.kind.label(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchPosition {
    pub branch: String,
    pub head: ObjectId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HistoryEdit {
    Squash {
        commits: Vec<ObjectId>,
        onto: ObjectId,
    },
    Reorder {
        commits: Vec<ObjectId>,
        before: Option<ObjectId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryBasis {
    /// The first commit of a squash group is a pick. The following steps use squash.
    pub squash: std::ops::Range<usize>,
    pub publication: Option<HistoryPublication>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryPublication {
    pub upstream_tip: ObjectId,
    pub affected_commits: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CherryPickDestination {
    Existing(Reference),
    New { name: String, start: ObjectId },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebaseBasis {
    pub fork: ObjectId,
    pub onto: ObjectId,
    pub mode: RebaseMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebaseMode {
    Linear,
    Interactive,
    PreserveMerges,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResetReview {
    pub target: ObjectId,
    pub head: ObjectId,
    pub branch: String,
    pub removed_commits: Vec<ObjectId>,
    pub index: StagedBasis,
}

#[derive(Clone, Copy)]
pub enum TransportTool {
    NativeCredentials,
    ConfiguredCredentials,
    ConfiguredAskpass,
    CredentialManager,
    SshDefault,
    SshWindows,
}

#[derive(Clone, Copy)]
pub enum LfsSetup {
    Filters,
    Hooks,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DiscardSource {
    Index,
    Head,
}

impl DiscardSource {
    pub fn supports(self, change: &Change) -> bool {
        use crate::ChangeKind;
        change.submodule.is_none()
            && change.kind != ChangeKind::Conflicted
            && (change.kind == ChangeKind::Untracked
                || matches!(change.worktree, b'M' | b'D' | b'T')
                || (self == Self::Head && change.is_staged()))
    }
}

pub const INDEX_RECOVERY: &str = "Native index reconciliation";

pub struct RecoveryReview {
    pub record: Vec<u8>,
    pub action: &'static str,
    pub branch: String,
    pub old_tip: Option<ObjectId>,
    pub current_tip: Option<ObjectId>,
    pub blocking_reason: Option<String>,
    pub can_release_lock: bool,
    pub can_rollback_assisted: bool,
    /// What a commit hook changed after the app prepared the commit.
    pub hook_changes: Vec<GitPath>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CommitIdentity {
    #[default]
    Git,
    Managed(Option<IdentityPerson>),
    AssignedGitHub {
        account: crate::GitHubAccount,
        person: IdentityPerson,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityPerson {
    pub name: String,
    pub email: String,
}

impl IdentityPerson {
    pub fn is_valid(&self) -> bool {
        let valid = |value: &str| {
            !value.trim().is_empty()
                && !value
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '<' | '>'))
        };
        valid(&self.name)
            && self
                .name
                .chars()
                .any(|character| character > ' ' && !".,:;<>\"\\'".contains(character))
            && valid(&self.email)
            && !self.email.chars().any(char::is_whitespace)
            && self.email.split_once('@').is_some_and(|(name, host)| {
                !name.is_empty() && !host.is_empty() && !host.contains('@')
            })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitAttribution {
    pub identity: CommitIdentity,
    pub author: IdentityPerson,
    pub committer: IdentityPerson,
    pub sign: bool,
}

#[derive(Clone, Copy)]
pub enum IgnoreScope {
    Path,
    /// The folder holding the file, or one `up` levels above that.
    Folder {
        up: usize,
    },
    Extension,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StashEntry {
    pub id: ObjectId,
    pub description: String,
    pub native_origin: Option<String>,
    pub desktop_marker: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StashPart {
    Staged,
    Working,
    Untracked,
}

pub struct StashFile {
    pub part: StashPart,
    pub change: Change,
    pub diff: DiffQuery,
}

pub struct CommitIntent {
    pub attribution: Option<CommitAttribution>,
    pub summary: String,
    pub body: String,
    pub coauthors: Vec<Coauthor>,
    pub sign_off: bool,
    pub amend: bool,
    pub allow_empty: bool,
    pub selection: CommitSelection,
}

pub struct CommitReceipt {
    pub branch: String,
    pub tip: ObjectId,
}

pub enum CommitSelection {
    Working {
        whole: Vec<Change>,
        basis: Option<CommitBasis>,
        partial: Vec<PartialSelection>,
        index: WorkingIndex,
    },
    Staged {
        basis: Option<StagedBasis>,
    },
}

pub enum WorkingIndex {
    Clean,
    Preserve(Option<StagedBasis>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedBasis(pub [u8; 32]);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitBasis(pub Vec<(GitPath, Option<[u8; 32]>)>);

pub struct Coauthor {
    pub name: String,
    pub email: String,
}

#[derive(Clone)]
pub struct PartialSelection {
    pub query: DiffQuery,
    pub reviewed_patch: Vec<u8>,
    pub lines: BTreeSet<LineId>,
}

#[derive(Debug)]
pub enum LocalOutcome {
    Applied(String),
    ReviewPullRebase(Box<PullRebaseReview>),
    Undone {
        message: String,
        summary: String,
        body: String,
        coauthors: Vec<String>,
    },
    Refused(String),
    Inspect(String),
    PushRejected {
        policy: PushPolicyRejection,
        committed: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushPolicyKind {
    BranchProtection,
    SecretScanning,
    WorkflowPermission,
    PrivateEmail,
    SingleSignOn,
}

impl PushPolicyKind {
    pub fn message(self) -> &'static str {
        match self {
            Self::BranchProtection => {
                "GitHub rejected the update under the branch's protection rules. Your local commits are still present."
            }
            Self::SecretScanning => {
                "GitHub found a secret in the pushed history. Remove it from the affected commits before retrying."
            }
            Self::WorkflowPermission => {
                "GitHub rejected a workflow-file update. Review the Git credential's workflow permissions before retrying."
            }
            Self::PrivateEmail => {
                "GitHub rejected a commit email under the account's privacy settings. Review the commit identity before rewriting affected commits."
            }
            Self::SingleSignOn => {
                "GitHub requires SAML authorization for the Git credential. Complete single sign-on for the organization before retrying."
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct PushPolicyRejection {
    pub kind: PushPolicyKind,
    pub remote: String,
    pub address: String,
    pub branch: String,
    pub tip: ObjectId,
}

#[derive(Debug)]
pub struct PullRebaseReview {
    pub source: Reference,
    pub expected: Status,
    pub review: ReplayReview,
    pub summaries: Vec<String>,
}
