use super::{Git, parse, review};
use desktop_core::{
    CancelToken, ChangeKind, CommandOutput, CommandSpec, CreateRepository, DiffQuery, IgnoreScope,
    LocalAction, LocalOutcome, LocalRequest, ObjectId, ProcessError, Reference, Status, Worktree,
};
mod clone;
mod commit;
mod conflict_suggestion;
mod lfs;
mod merge;
mod operation;
use operation::{external_operation, marker_exists, operation};
pub(super) use operation::{inspect_operation, inspect_with_records};
mod recovery;
mod recursive_pull;
pub use recursive_pull::NestedIdentity;
mod pull_request;
mod remote_edit;
mod remote_refs;
mod replay;
mod ssh_trust;
mod stash_drop;
#[cfg(windows)]
mod submodules;
mod sync;
mod trash;
mod worktrees;
use std::{
    ffi::OsString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const RECOVERY_MARKER: &str = "desktop-native-index-recovery";

type Result<T> = std::result::Result<T, String>;

impl Git {
    /// The root `.gitignore` as text, or `None` when there is none.
    pub fn ignore_file(&self, worktree: &Worktree) -> Result<Option<String>> {
        let bytes = read_limited(&worktree.root.join(".gitignore"), 1024 * 1024)
            .map_err(|_| "The root .gitignore must be a regular text file under 1 MiB.")?;
        bytes
            .map(|bytes| {
                String::from_utf8(bytes)
                    .map_err(|_| "The root .gitignore is not UTF-8 text.".into())
            })
            .transpose()
    }

    /// Replaces the root `.gitignore`, refusing when it changed since `original` was read.
    pub fn save_ignore_file(
        &self,
        worktree: &Worktree,
        original: Option<&str>,
        text: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        if text.len() > 1024 * 1024 || text.contains('\0') {
            return Err("The ignore rules must be text under 1 MiB.".into());
        }
        let ignore = worktree.root.join(".gitignore");
        let mut prepared = tempfile::NamedTempFile::new_in(&worktree.root)
            .map_err(|_| "Could not prepare .gitignore.")?;
        prepared
            .write_all(text.as_bytes())
            .and_then(|()| prepared.as_file().sync_all())
            .map_err(|_| "Could not save the prepared ignore rules.")?;
        if self.ignore_file(worktree)?.as_deref() != original
            || cancel.is_cancelled()
            || operation(worktree).is_some()
        {
            return Err(
                "The ignore file or Git operation state changed. Review and try again.".into(),
            );
        }
        if original.is_some() {
            prepared
                .persist(&ignore)
                .map_err(|_| "Could not update .gitignore.")?;
        } else {
            prepared
                .persist_noclobber(&ignore)
                .map_err(|_| "Could not create .gitignore. Existing files were preserved.")?;
        }
        Ok(())
    }

    pub fn stash_files(
        &self,
        worktree: &Worktree,
        stash: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::StashFile>> {
        use desktop_core::{StashFile, StashPart};
        if !self
            .stashes(worktree, cancel)?
            .iter()
            .any(|entry| &entry.id == stash)
        {
            return Err("The selected entry is no longer in this repository's stash list.".into());
        }
        let (_, parents) = self.commit_shape(worktree, stash, cancel)?;
        let [base, index, rest @ ..] = parents.as_slice() else {
            return Err("The selected entry does not contain a stash index.".into());
        };
        if rest.len() > 1 || self.commit_shape(worktree, index, cancel)?.1 != [base.clone()] {
            return Err("The selected entry has an unsupported stash structure.".into());
        }
        let mut files = Vec::new();
        for (part, tip, base) in [
            (StashPart::Staged, Some(index), Some(base)),
            (StashPart::Working, Some(stash), Some(index)),
            (StashPart::Untracked, rest.first(), None),
        ] {
            let Some(tip) = tip else {
                continue;
            };
            if base.is_none() && !self.commit_shape(worktree, tip, cancel)?.1.is_empty() {
                return Err("The untracked stash snapshot has an unexpected parent.".into());
            }
            let (changes, _) = self
                .changed_paths_for_revisions(worktree, [(tip, base)], cancel)
                .map_err(|error| error.to_string())?;
            files.extend(changes.into_iter().map(|change| StashFile {
                part,
                diff: DiffQuery::Revisions {
                    base: base.cloned(),
                    tip: tip.clone(),
                    path: change.path.clone(),
                },
                change,
            }));
        }
        Ok(files)
    }

    pub fn local_path(
        &self,
        worktree: &Worktree,
        path: Option<&desktop_core::GitPath>,
    ) -> Result<PathBuf> {
        let Some(path) = path else {
            return Ok(worktree.root.clone());
        };
        let relative =
            review::relative_path(path).map_err(|_| "The selected file name is unsupported.")?;
        let full = review::worktree_path(&worktree.root, &relative)
            .map_err(|_| "The selected file moved outside the working folder.")?;
        let physical = full
            .canonicalize()
            .map_err(|_| "The selected file is unavailable.")?;
        if !physical.starts_with(&worktree.root)
            || physical.starts_with(&worktree.git_dir)
            || physical.starts_with(&worktree.common_dir)
        {
            return Err("The selected file points outside working files.".into());
        }
        Ok(full)
    }

    pub(super) fn stashes(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::StashEntry>> {
        let bytes = self
            .read(
                &worktree.root,
                "stash list",
                &["stash", "list", "--format=%H%x09%gs"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        Ok(bytes
            .split(|byte| *byte == b'\n')
            .filter_map(|entry| {
                let separator = entry.iter().position(|byte| *byte == b'\t')?;
                let id = ObjectId::parse(&entry[..separator], worktree.object_format)?;
                let raw = String::from_utf8_lossy(&entry[separator + 1..]);
                let desktop_marker = raw
                    .rsplit_once("!!GitHub_Desktop<")
                    .and_then(|(_, branch)| branch.strip_suffix('>'))
                    .filter(|branch| !branch.is_empty())
                    .map(str::to_owned);
                let records = worktree.common_dir.join("desktop-native-stashes");
                let native_origin = records
                    .canonicalize()
                    .ok()
                    .filter(|path| path == &records)
                    .and_then(|path| read_limited(&path.join(id.as_str()), 4096).ok().flatten())
                    .and_then(|bytes| String::from_utf8(bytes).ok());
                let description = raw
                    .chars()
                    .filter(|character| !character.is_control())
                    .collect();
                Some(desktop_core::StashEntry {
                    id,
                    description,
                    native_origin,
                    desktop_marker,
                })
            })
            .collect())
    }

    /// Creates a repository. The text says what the user still has to do, if anything.
    pub fn create_repository(
        &self,
        target: &Path,
        request: &CreateRepository,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let parent = target
            .parent()
            .ok_or("Choose a new folder inside an existing directory.")?;
        if !target.is_absolute() || cancel.is_cancelled() {
            return Err("Choose an absolute repository destination and try again.".into());
        }
        match self.discover(parent, cancel) {
            Err(super::Error::NotRepository) => {}
            Ok(_) | Err(super::Error::Bare | super::Error::OutsideWorktree) => {
                return Err("Choose a destination outside an existing Git repository.".into());
            }
            Err(error) => return Err(error.to_string()),
        }
        let license = match request.license.as_ref() {
            Some(desktop_core::LicenseTemplate::Mit { year, holder }) => {
                if !(1000..=9999).contains(year)
                    || holder.trim().is_empty()
                    || holder.chars().any(char::is_control)
                {
                    return Err(
                        "Enter a four-digit year and the copyright holder for the MIT license."
                            .into(),
                    );
                }
                Some(
                    include_str!("../assets/mit.txt")
                        .replace("\r\n", "\n")
                        .replace("[year]", &year.to_string())
                        .replace("[fullname]", holder.trim()),
                )
            }
            None => None,
        };
        if request.ignore_rules.contains('\0') {
            return Err("Initial ignore rules must be text patterns.".into());
        }
        let branch = &request.branch;
        if branch.is_empty()
            || branch.starts_with('-')
            || branch == "HEAD"
            || branch.starts_with("refs/")
            || self
                .read(
                    parent,
                    "initial branch",
                    &["check-ref-format", &format!("refs/heads/{branch}")],
                    cancel,
                )
                .is_err()
        {
            return Err("Enter a valid initial branch name.".into());
        }
        if cancel.is_cancelled() {
            return Err("Repository creation was cancelled.".into());
        }
        if request.existing_folder {
            if !target
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir())
                || target.canonicalize().ok().as_deref() != Some(target)
            {
                return Err("Select the physical path of an existing folder.".into());
            }
            match self.discover(target, cancel) {
                Err(super::Error::NotRepository) => {}
                Ok(_) | Err(super::Error::Bare | super::Error::OutsideWorktree) => {
                    return Err("This folder already belongs to a Git repository. Use Open Folder to inspect it.".into());
                }
                Err(error) => return Err(error.to_string()),
            }
            for (name, enabled) in [
                (".git", true),
                ("README.md", request.readme),
                (".gitignore", !request.ignore_rules.trim().is_empty()),
                ("LICENSE", license.is_some()),
            ] {
                if enabled
                    && !target
                        .join(name)
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
                {
                    return Err(format!(
                        "{name} is already present or unavailable. Existing files were left in place."
                    ));
                }
            }
            if cancel.is_cancelled() {
                return Err("Repository creation was cancelled.".into());
            }
            fs::create_dir(target.join(".git"))
                .map_err(|_| "The Git metadata directory appeared or could not be reserved.")?;
        } else {
            fs::create_dir(target).map_err(
                |_| "Choose a new folder or explicitly select an existing folder. Existing files were left in place.",
            )?;
        }
        let args = arguments(&["init", "--initial-branch", branch]);
        self.local_command(target, &args, None, None, cancel).and_then(checked)
            .map_err(|error| format!("Git initialization could not be verified. Inspect the destination folder before retrying. {error}"))?;
        let write = |name: &str, bytes: &[u8]| -> Result<()> {
            OpenOptions::new().write(true).create_new(true).open(target.join(name))
                .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
                .map_err(|_| format!("Git initialized the folder, but writing {name} failed. Use Open Folder to inspect the repository."))
        };
        if request.readme {
            let name = Some(request.title.trim())
                .filter(|title| !title.is_empty())
                .or_else(|| target.file_name().and_then(|name| name.to_str()))
                .unwrap_or("Repository");
            // Desktop's defaultReadmeContents: the name, then the description when there is one.
            let description = request.description.trim();
            let contents = if description.is_empty() {
                format!("# {name}\n")
            } else {
                format!("# {name}\n{description}\n")
            };
            write("README.md", contents.as_bytes())?;
        }
        if !request.ignore_rules.trim().is_empty() {
            write(
                ".gitignore",
                format!("{}\n", request.ignore_rules.trim_end_matches(['\r', '\n'])).as_bytes(),
            )?;
        }
        if let Some(license) = license {
            write("LICENSE", license.as_bytes())?;
        }
        if !request.initial_commit || request.existing_folder {
            return Ok(None);
        }
        // Desktop's default.
        write(
            ".gitattributes",
            b"# Auto detect text files and perform LF normalization\n* text=auto\n",
        )?;
        let run = |args: &[&str]| {
            self.local_command(target, &arguments(args), None, None, cancel)
                .and_then(checked)
        };
        let committed =
            run(&["add", "--all"]).and_then(|_| run(&["commit", "--message", "Initial commit"]));
        let Err(error) = committed else {
            return Ok(None);
        };
        // A hook that runs after the commit can fail too.
        if run(&["rev-parse", "--quiet", "--verify", "HEAD"]).is_ok() {
            return Ok(None);
        }
        // Left staged, the files would be in the way of an ordinary commit.
        let _ = run(&["read-tree", "--empty"]);
        Ok(Some(format!(
            "Created the repository, but the initial commit failed. Commit the files in Changes. {error}"
        )))
    }

    pub fn mutate_local(
        &self,
        worktree: &Worktree,
        request: &LocalRequest,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        self.mutate_with_nested_leases(worktree, request, &|_| None, cancel)
    }

    pub fn mutate_with_nested_leases(
        &self,
        worktree: &Worktree,
        request: &LocalRequest,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        match &request.action {
            LocalAction::ResumeRecursivePull(bytes) => {
                return self.resume_recursive_pull(
                    worktree,
                    &request.expected,
                    bytes,
                    identity,
                    cancel,
                );
            }
            LocalAction::DismissRecursivePull(bytes) => {
                return self.dismiss_recursive_pull(worktree, &request.expected, bytes, cancel);
            }
            LocalAction::ApplyConflictSuggestions(suggestions) => {
                return self.apply_conflict_suggestions(
                    worktree,
                    &request.expected,
                    suggestions,
                    cancel,
                );
            }
            LocalAction::ResumeOperation(review)
                if recursive_pull::pending(worktree)
                    && self.recursive_operation_matches(worktree, &review.operation) =>
            {
                let record = recursive_pull::record(worktree).ok().flatten();
                let result = self.run_operation_step(worktree, &request.expected, review, cancel);
                if matches!(review.step, desktop_core::OperationStep::Abort)
                    && let (Some(record), LocalOutcome::Applied(message)) = (record, &result)
                {
                    return self.finish_recursive_abort(worktree, &record, message);
                }
                return result;
            }
            _ if recursive_pull::pending(worktree) => {
                return LocalOutcome::Refused(
                    "Review the interrupted recursive pull first.".into(),
                );
            }
            _ => {}
        }
        if let LocalAction::AcknowledgeOperation(records) = &request.action {
            return self
                .acknowledge_operation(worktree, &request.expected, records, cancel)
                .unwrap_or_else(LocalOutcome::Refused);
        }
        if let LocalAction::ResumeOperation(review) = &request.action {
            return self.run_operation_step(worktree, &request.expected, review, cancel);
        }
        if let LocalAction::ClearRecovery(record) = &request.action {
            return self
                .clear_recovery(worktree, &request.expected, record, cancel)
                .unwrap_or_else(LocalOutcome::Refused);
        }
        if let LocalAction::RollbackAssisted(record) = &request.action {
            return self
                .rollback_assisted_recovery(worktree, &request.expected, record, cancel)
                .unwrap_or_else(LocalOutcome::Refused);
        }
        if let LocalAction::ReleaseRecoveryLock(record) = &request.action {
            return self
                .release_recovery_lock(worktree, &request.expected, record, cancel)
                .unwrap_or_else(LocalOutcome::Refused);
        }
        if let Err(message) = self.expect_local(worktree, &request.expected, cancel) {
            return LocalOutcome::Refused(message);
        }
        match &request.action {
            LocalAction::Merge(review) => {
                return self.run_merge(worktree, &request.expected, review, cancel);
            }
            LocalAction::Replay(review) => {
                return self.run_replay(worktree, &request.expected, review, cancel);
            }
            LocalAction::EditHistory { edit, review } => {
                return self.run_history_edit(worktree, &request.expected, edit, review, cancel);
            }
            LocalAction::CherryPickTo {
                destination,
                review,
            } => {
                return self.run_cherry_pick_destination(
                    worktree,
                    &request.expected,
                    destination,
                    review,
                    cancel,
                );
            }
            LocalAction::Rebase { source, review } => {
                return self.run_rebase(worktree, &request.expected, source, review, cancel);
            }
            LocalAction::ApplyPullRebase {
                source,
                review,
                order,
            } => {
                return self.apply_pull_rebase(
                    worktree,
                    &request.expected,
                    source,
                    review,
                    order,
                    identity,
                    cancel,
                );
            }
            LocalAction::Reset(review) => {
                return self.run_reset(worktree, &request.expected, review, cancel);
            }
            LocalAction::SetCommitIdentity(_) => {
                return LocalOutcome::Refused(
                    "Commit identity assignments belong to the native profile.".into(),
                );
            }
            LocalAction::SetSyncPreferences(_) => {
                return LocalOutcome::Refused(
                    "Synchronization preferences belong to the native profile.".into(),
                );
            }
            LocalAction::DiscardFiles { .. } => {
                return LocalOutcome::Refused(
                    "Whole-file discard requires the platform Recycle Bin adapter.".into(),
                );
            }
            LocalAction::Commit(intent) => {
                return self.commit_local(worktree, &request.expected, intent, &mut None, cancel);
            }
            LocalAction::ApplyAssisted(batch) => {
                return self.apply_assisted(worktree, &request.expected, batch, cancel);
            }
            LocalAction::Synchronize(review) => {
                return self.synchronize(worktree, &request.expected, review, identity, cancel);
            }
            LocalAction::EditRemote(review) => {
                return self.edit_remote(worktree, &request.expected, review, cancel);
            }
            LocalAction::ChangeRemoteRef(review) => {
                return self.change_remote_ref(worktree, &request.expected, review, cancel);
            }
            LocalAction::UndoCommit => {
                return self
                    .undo_commit(worktree, &request.expected, cancel)
                    .unwrap_or_else(LocalOutcome::Refused);
            }
            LocalAction::DiscardLines(selection) => {
                return self
                    .discard_lines(worktree, &request.expected, selection, cancel)
                    .unwrap_or_else(LocalOutcome::Refused);
            }
            LocalAction::Ignore { paths, scope } => {
                return self
                    .ignore_paths(worktree, &request.expected, paths, *scope, cancel)
                    .unwrap_or_else(LocalOutcome::Refused);
            }
            _ => {}
        }
        match self.run_local_action(worktree, request, cancel) {
            Ok(message) => LocalOutcome::Applied(message),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }

    fn expect_local(
        &self,
        worktree: &Worktree,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<()> {
        if recursive_pull::pending(worktree) {
            return Err("Review the interrupted recursive pull first.".into());
        }
        self.expect_git_state(worktree, expected, cancel)
    }

    fn expect_git_state(
        &self,
        worktree: &Worktree,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<()> {
        if cancel.is_cancelled() {
            return Err("The local action was cancelled before it changed Git state.".into());
        }
        if let Some(operation) = operation(worktree) {
            return Err(format!(
                "Finish the existing Git operation ({}) before starting a local action.",
                operation.label()
            ));
        }
        let status = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if status
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Conflicted)
        {
            return Err(
                "Resolve the unmerged index entries in Git before starting a local action.".into(),
            );
        }
        if &status != expected || operation(worktree).is_some() {
            let changed = if status.head != expected.head || status.branch != expected.branch {
                "The checked-out branch or tip changed."
            } else if status.changes != expected.changes {
                "The working tree or index changed."
            } else if status.upstream != expected.upstream
                || status.divergence != expected.divergence
            {
                "The upstream branch or tracking state changed."
            } else {
                "A Git operation started."
            };
            return Err(format!(
                "{changed} Review the refreshed state and try again."
            ));
        }
        Ok(())
    }

    fn local_command(
        &self,
        root: &Path,
        args: &[OsString],
        index: Option<&Path>,
        stdin: Option<Vec<u8>>,
        cancel: &CancelToken,
    ) -> Result<CommandOutput> {
        self.local_command_with_identity(root, args, index, stdin, &[], cancel)
    }

    fn local_command_with_identity(
        &self,
        root: &Path,
        args: &[OsString],
        index: Option<&Path>,
        stdin: Option<Vec<u8>>,
        identity: &[(&str, &str)],
        cancel: &CancelToken,
    ) -> Result<CommandOutput> {
        self.process
            .run(&self.local_spec(root, args, index, stdin, identity), cancel)
            .map_err(local_process_error)
    }

    fn local_spec(
        &self,
        root: &Path,
        args: &[OsString],
        index: Option<&Path>,
        stdin: Option<Vec<u8>>,
        identity: &[(&str, &str)],
    ) -> CommandSpec {
        let mut environment = vec![
            ("LC_ALL".into(), "C".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_NO_LAZY_FETCH".into(), "1".into()),
            ("GIT_ALLOW_PROTOCOL".into(), "".into()),
        ];
        if let Some(index) = index {
            environment.push(("GIT_INDEX_FILE".into(), git_index_argument(index)));
        }
        environment.extend(self.child_path());
        environment.extend(
            identity
                .iter()
                .map(|(key, value)| ((*key).into(), (*value).into())),
        );
        let arguments = [
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "color.ui=false",
        ]
        .into_iter()
        .map(OsString::from)
        .chain(args.iter().cloned())
        .collect();
        CommandSpec {
            program: self.executable.clone(),
            directory: root.into(),
            arguments,
            stdin,
            environment,
            strip_environment_prefix: "GIT_",
            timeout: Duration::from_secs(120),
            output_limit: 4 * 1024 * 1024,
            diagnostic_limit: 16 * 1024,
            nul_output: false,
        }
    }

    fn run_local_action(
        &self,
        worktree: &Worktree,
        request: &LocalRequest,
        cancel: &CancelToken,
    ) -> Result<String> {
        let root = &worktree.root;
        let call = |args: &[&str]| {
            self.local_command(root, &arguments(args), None, None, cancel)
                .and_then(checked)
        };
        let name = |value: &str, prefix: &str| -> Result<()> {
            if value.is_empty()
                || value.starts_with('-')
                || value == "HEAD"
                || value.starts_with("refs/")
            {
                return Err("Enter a valid short Git name.".into());
            }
            self.read(
                root,
                "ref name",
                &["check-ref-format", &format!("{prefix}{value}")],
                cancel,
            )
            .map(|_| ())
            .map_err(|_| "Enter a valid short Git name.".into())
        };
        let branch = |reference: &Reference| -> Result<String> {
            let current = self
                .refs(worktree, cancel)
                .map_err(|error| error.to_string())?;
            if !current.contains(reference) {
                return Err("The branch moved or its worktree or upstream changed.".into());
            }
            reference
                .name
                .strip_prefix("refs/heads/")
                .map(str::to_owned)
                .ok_or_else(|| "Choose a local branch.".into())
        };
        let clean = || {
            if request.expected.changes.is_empty() {
                Ok(())
            } else {
                Err("Commit or stash the working changes first, or explicitly choose to carry them when switching branches.".to_owned())
            }
        };
        let message = match &request.action {
            LocalAction::ConfigureLfs(setup) => {
                return self.configure_lfs(worktree, *setup, cancel);
            }
            LocalAction::TrustSshHost(review) => {
                return self.trust_ssh_host(worktree, &request.expected, review, cancel);
            }
            LocalAction::SetTransportTool(tool) => {
                use desktop_core::TransportTool::*;
                let (key, value) = match tool {
                    NativeCredentials => {
                        if self.credentials.is_none() {
                            return Err(
                                "The native credential broker is unavailable on this host.".into(),
                            );
                        }
                        ("desktop-native.credentialHelper", "native")
                    }
                    ConfiguredCredentials => ("desktop-native.credentialHelper", "configured"),
                    ConfiguredAskpass => ("desktop-native.credentialHelper", "askpass"),
                    CredentialManager => ("desktop-native.credentialHelper", "manager"),
                    SshDefault => ("desktop-native.sshClient", "default"),
                    SshWindows => {
                        sync::windows_ssh_command()?;
                        ("desktop-native.sshClient", "windows")
                    }
                };
                call(&["config", "--local", key, value])?;
                "Repository transport preference saved."
            }
            LocalAction::SetUpstream(reference) | LocalAction::CheckoutTracking(reference) => {
                let checkout = matches!(&request.action, LocalAction::CheckoutTracking(_));
                return self.restore_tracking(
                    worktree,
                    &request.expected,
                    reference,
                    checkout,
                    cancel,
                );
            }
            LocalAction::CheckoutPullRequest(review) => {
                return self.checkout_pull_request(worktree, &request.expected, review, cancel);
            }
            LocalAction::CreateBranch { name: value, start } => {
                name(value, "refs/heads/")?;
                call(&["branch", "--no-track", "--", value, start.as_str()])?;
                "Branch created."
            }
            LocalAction::SwitchBranch {
                branch: reference, ..
            }
            | LocalAction::StashAndSwitch(reference) => {
                let value = branch(reference)?;
                if reference.worktree.is_some()
                    || request.expected.branch.as_deref() == Some(value.as_str())
                {
                    return Err("This branch is already checked out in a worktree.".into());
                }
                let stashed = match request.action {
                    LocalAction::StashAndSwitch(_) if !request.expected.changes.is_empty() => {
                        let id =
                            self.create_stash(worktree, &request.expected, true, None, cancel)?;
                        branch(reference).map_err(|error| {
                            format!("{error} Your changes are still in stash {}.", id.short())
                        })?;
                        Some(id)
                    }
                    LocalAction::SwitchBranch {
                        carry_changes: false,
                        ..
                    } => {
                        clean()?;
                        None
                    }
                    _ => None,
                };
                let switched = call(&[
                    "switch",
                    "--no-overwrite-ignore",
                    "--no-guess",
                    "--no-recurse-submodules",
                    "--",
                    &value,
                ]).and_then(|_| {
                    let observed = self.status(worktree, &CancelToken::default()).map_err(|error| error.to_string())?;
                    if observed.branch.as_deref() != Some(value.as_str()) || observed.head.as_ref() != Some(&reference.object) {
                        return Err("The branch or tip changed during checkout. Inspect the current working tree.".into());
                    }
                    Ok(())
                });
                if let Some(id) = stashed {
                    switched.map_err(|error| {
                        format!("{error} Your changes are still in stash {}.", id.short())
                    })?;
                    return Ok(format!(
                        "Switched branch. Working changes are retained in stash {}.",
                        id.short()
                    ));
                }
                switched?;
                return Ok("Switched branch.".into());
            }
            LocalAction::RenameBranch {
                branch: reference,
                name: value,
            } => {
                let previous = branch(reference)?;
                name(value, "refs/heads/")?;
                if request.expected.branch.as_deref() != Some(previous.as_str())
                    && reference.worktree.is_some()
                {
                    return Err("This branch is in use by another worktree.".into());
                }
                let stashes = self.stashes(worktree, cancel)?;
                call(&["branch", "--move", "--", &previous, value])?;
                for stash in stashes
                    .iter()
                    .filter(|stash| stash.native_origin.as_deref() == Some(&previous))
                {
                    if let Err(error) = reassociate_stash(worktree, &stash.id, &previous, value) {
                        return Err(format!(
                            "Renamed {previous} to {value}. Could not update stash {}: {error}",
                            stash.id.short()
                        ));
                    }
                }
                "Branch renamed."
            }
            LocalAction::DeleteBranch(reference) => {
                let value = branch(reference)?;
                let head = request
                    .expected
                    .head
                    .as_ref()
                    .ok_or("The current branch has no commits.")?;
                self.read(
                    root,
                    "branch ancestry",
                    &[
                        "merge-base",
                        "--is-ancestor",
                        reference.object.as_str(),
                        head.as_str(),
                    ],
                    cancel,
                )
                .map_err(|_| "The branch has commits outside the current history.".to_owned())?;
                call(&["branch", "--delete", "--", &value])?;
                "Merged local branch deleted."
            }
            LocalAction::PruneGitHubBranch { remote, reviewed } => {
                self.prune_reviewed_github_branch(
                    worktree,
                    remote,
                    reviewed,
                    std::time::SystemTime::now(),
                    cancel,
                )?;
                "Reviewed local branch deleted."
            }
            LocalAction::Detach(commit) => {
                clean()?;
                call(&[
                    "switch",
                    "--no-overwrite-ignore",
                    "--detach",
                    "--no-recurse-submodules",
                    "--",
                    commit.as_str(),
                ])?;
                "Detached HEAD. Create a branch to keep new commits reachable."
            }
            LocalAction::CreateTag {
                name: value,
                commit,
            } => {
                name(value, "refs/tags/")?;
                call(&["tag", "--no-sign", "--", value, commit.as_str()])?;
                "Local tag created."
            }
            LocalAction::Stash { include_untracked } => {
                let id = self.create_stash(
                    worktree,
                    &request.expected,
                    *include_untracked,
                    None,
                    cancel,
                )?;
                return Ok(format!(
                    "Created stash {}. You can apply or drop it from Stashes.",
                    id.short()
                ));
            }
            LocalAction::StashFiles { paths, basis } => {
                let expected = &request.expected;
                if expected.changes.iter().any(|change| change.index != b'.') {
                    return Err(
                        "Stashing selected files requires an index without staged changes.".into(),
                    );
                }
                if paths.is_empty()
                    || paths.iter().any(|change| {
                        !matches!(change.kind, ChangeKind::Tracked | ChangeKind::Untracked)
                            || change.original.is_some()
                            || change.submodule.is_some()
                    })
                    || basis.as_ref() != Some(&self.whole_basis(worktree, expected, paths, cancel)?)
                {
                    return Err("Select supported unstaged files again. A path is unsupported or changed since review.".into());
                }
                let id = self.create_stash(worktree, expected, true, Some(paths), cancel)?;
                return Ok(format!(
                    "Stashed {} selected files as {}.",
                    paths.len(),
                    id.short()
                ));
            }
            LocalAction::ApplyStash(id) => {
                clean()?;
                let entries = self
                    .read(
                        root,
                        "stash entries",
                        &["stash", "list", "--format=%H"],
                        cancel,
                    )
                    .map_err(|error| error.to_string())?;
                if !entries
                    .split(|byte| *byte == b'\n')
                    .any(|entry| entry == id.as_str().as_bytes())
                {
                    return Err("That stash is no longer in this repository's stash list.".into());
                }
                call(&["stash", "apply", "--index", id.as_str()]).map_err(|error| {
                    format!("{error} The native app retained the stash. Inspect the working tree before applying it again.")
                })?;
                "Stash applied. The source stash was retained."
            }
            LocalAction::DropStash(id) => {
                return self.drop_native_stash(worktree, id, &request.expected, cancel);
            }
            LocalAction::SetIdentity { name, email } => {
                validate_identity(name, email)?;
                call(&["config", "--local", "--", "user.name", name])?;
                call(&["config", "--local", "--", "user.email", email]).map_err(|error| {
                    format!("The local name was saved. The local email could not be saved. {error}")
                })?;
                "Local Git identity saved."
            }
            LocalAction::Reset(_)
            | LocalAction::Rebase { .. }
            | LocalAction::ApplyPullRebase { .. }
            | LocalAction::Replay(_)
            | LocalAction::EditHistory { .. }
            | LocalAction::CherryPickTo { .. }
            | LocalAction::Merge(_)
            | LocalAction::ResumeOperation(_)
            | LocalAction::AcknowledgeOperation(_)
            | LocalAction::ResumeRecursivePull(_)
            | LocalAction::DismissRecursivePull(_)
            | LocalAction::Commit(_)
            | LocalAction::ApplyAssisted(_)
            | LocalAction::ApplyConflictSuggestions(_)
            | LocalAction::Synchronize(_)
            | LocalAction::EditRemote(_)
            | LocalAction::ChangeRemoteRef(_)
            | LocalAction::UndoCommit
            | LocalAction::DiscardLines(_)
            | LocalAction::DiscardFiles { .. }
            | LocalAction::SetCommitIdentity(_)
            | LocalAction::SetSyncPreferences(_)
            | LocalAction::ClearRecovery(_)
            | LocalAction::RollbackAssisted(_)
            | LocalAction::ReleaseRecoveryLock(_)
            | LocalAction::Ignore { .. } => unreachable!(),
        };
        self.status(worktree, &CancelToken::default()).map_err(|_| {
            format!("{message} Refresh could not verify the working state. Inspect the repository before retrying.")
        })?;
        Ok(message.into())
    }

    fn create_stash(
        &self,
        worktree: &Worktree,
        expected: &Status,
        include_untracked: bool,
        selected: Option<&[desktop_core::Change]>,
        cancel: &CancelToken,
    ) -> Result<ObjectId> {
        if expected.head.is_none() || expected.changes.is_empty() {
            return Err("Stashing needs a commit and working changes.".into());
        }
        let token = tempfile::Builder::new()
            .prefix("desktop-native-")
            .tempdir_in(&worktree.git_dir)
            .map_err(|_| "Could not assign the stash a unique label.")?;
        let label = token
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("Could not prepare the stash label.")?;
        let mut args = vec!["stash", "push", "--message", label];
        if include_untracked {
            args.push("--include-untracked");
        }
        let input = selected.map(|selected| {
            args.extend(["--pathspec-from-file=-", "--pathspec-file-nul"]);
            let mut input = Vec::new();
            for change in selected {
                input.extend_from_slice(b":(top,literal)");
                input.extend_from_slice(change.path.bytes());
                input.push(0);
            }
            input
        });
        checked(self.local_command(&worktree.root, &arguments(&args), None, input, cancel)?)?;
        let recheck = CancelToken::default();
        let entry = self
            .stashes(worktree, &recheck)?
            .into_iter()
            .find(|entry| entry.description.ends_with(label))
            .ok_or(
                "Git did not report the new stash. Inspect the stash list and remaining changes.",
            )?;
        let id = entry.id;
        let records = worktree.common_dir.join("desktop-native-stashes");
        fs::create_dir_all(&records)
            .and_then(|()| {
                if records.canonicalize()? != records {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Invalid stash record directory.",
                    ));
                }
                let record = records.join(id.as_str());
                File::create_new(record).and_then(|mut file| {
                    file.write_all(
                        expected
                            .branch
                            .as_deref()
                            .unwrap_or("Detached HEAD")
                            .as_bytes(),
                    )
                    .and_then(|()| file.sync_all())
                })
            })
            .map_err(|_| {
                format!(
                    "Created stash {}, but its native branch record could not be saved.",
                    id.short()
                )
            })?;
        let after = self
            .status(worktree, &recheck)
            .map_err(|error| error.to_string())?;
        if after.head != expected.head
            || after.branch != expected.branch
            || after.changes.iter().any(|change| match selected {
                Some(paths) => paths.iter().any(|before| before.path == change.path),
                None => {
                    change.kind != ChangeKind::Untracked
                        || (include_untracked
                            && expected
                                .changes
                                .iter()
                                .any(|before| before.path == change.path))
                }
            })
        {
            return Err(format!(
                "Created stash {}, but Git state changed or requested changes remain. Inspect the repository.",
                id.short()
            ));
        }
        if let Some(paths) = selected {
            let saved = self.stash_files(worktree, &id, &recheck)?;
            if saved
                .iter()
                .any(|file| !paths.iter().any(|change| change.path == file.change.path))
                || paths
                    .iter()
                    .any(|change| !saved.iter().any(|file| file.change.path == change.path))
            {
                return Err(format!(
                    "Stash {} was retained. Its files differ from the selected paths. Inspect the stash before applying it.",
                    id.short()
                ));
            }
        }
        Ok(id)
    }

    fn ignore_paths(
        &self,
        worktree: &Worktree,
        expected: &Status,
        paths: &[desktop_core::GitPath],
        scope: IgnoreScope,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let mut patterns = std::collections::BTreeSet::new();
        for path in paths {
            let raw = std::str::from_utf8(path.bytes())
                .map_err(|_| "This name cannot be expressed as a text ignore rule.")?;
            if !expected.changes.iter().any(|change| change.path == *path)
                || raw
                    .rsplit('/')
                    .next()
                    .is_none_or(|name| name.eq_ignore_ascii_case(".gitignore"))
            {
                continue;
            }
            review::relative_path(path).map_err(|_| "A selected path is invalid.")?;
            if raw.chars().any(char::is_control) {
                return Err(
                    "A selected name contains characters that cannot be used in an ignore rule."
                        .into(),
                );
            }
            let pattern = match scope {
                IgnoreScope::Path => format!("/{}", escape_ignore(raw)),
                IgnoreScope::Folder { up } => {
                    let Some(parent) = raw.rmatch_indices('/').nth(up).map(|(end, _)| &raw[..end])
                    else {
                        continue;
                    };
                    format!("/{}/", escape_ignore(parent))
                }
                IgnoreScope::Extension => {
                    let basename = raw.rsplit('/').next().unwrap_or_default();
                    let Some((stem, extension)) = basename.rsplit_once('.') else {
                        continue;
                    };
                    if stem.is_empty() || extension.is_empty() {
                        continue;
                    }
                    format!("*.{}", escape_ignore(extension))
                }
            };
            patterns.insert(pattern);
        }
        if patterns.is_empty() {
            return Err("Select files that can be ignored. A .gitignore file is skipped.".into());
        }
        let ignore = worktree.root.join(".gitignore");
        let original = read_limited(&ignore, 1024 * 1024)
            .map_err(|_| "The root .gitignore must be a regular text file under 1 MiB.")?;
        let mut bytes = original.clone().unwrap_or_default();
        if bytes.contains(&0) {
            return Err("The root .gitignore is not a text file.".into());
        }
        patterns.retain(|pattern| {
            !bytes
                .split(|byte| *byte == b'\n')
                .any(|line| line.strip_suffix(b"\r").unwrap_or(line) == pattern.as_bytes())
        });
        if patterns.is_empty() {
            return Ok(LocalOutcome::Applied(
                "Those ignore rules already exist.".into(),
            ));
        }
        if !bytes.is_empty() && !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        for pattern in patterns {
            writeln!(bytes, "{pattern}").map_err(|_| "Could not prepare the ignore pattern.")?;
        }
        let mut prepared = tempfile::NamedTempFile::new_in(&worktree.root)
            .map_err(|_| "Could not prepare .gitignore.")?;
        prepared
            .write_all(&bytes)
            .and_then(|()| prepared.as_file().sync_all())
            .map_err(|_| "Could not save the prepared ignore rules.")?;
        if read_limited(&ignore, 1024 * 1024)? != original
            || cancel.is_cancelled()
            || operation(worktree).is_some()
        {
            return Err(
                "The ignore file or Git operation state changed. Review and try again.".into(),
            );
        }
        if original.is_some() {
            prepared
                .persist(&ignore)
                .map_err(|_| "Could not update .gitignore.")?;
        } else {
            prepared
                .persist_noclobber(&ignore)
                .map_err(|_| "Could not create .gitignore. Existing files were preserved.")?;
        }
        Ok(LocalOutcome::Applied(
            "Updated .gitignore with the selected rules.".into(),
        ))
    }

    fn discard_lines(
        &self,
        worktree: &Worktree,
        expected: &Status,
        selection: &desktop_core::PartialSelection,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let DiffQuery::Worktree { head, change, .. } = &selection.query else {
            return Err("Choose selected lines from a working file.".into());
        };
        if head != &expected.head || !expected.changes.contains(change) || change.index != b'.' {
            return Err("The selected path changed or contains staged edits. Review it again before discarding lines.".into());
        }
        let root = &worktree.root;
        let relative =
            review::relative_path(&change.path).map_err(|_| "The selected path is unavailable.")?;
        let path = review::worktree_path(root, &relative)
            .map_err(|_| "The selected path moved outside the working folder.")?;
        let recheck = || -> Result<desktop_core::DiffReview> {
            let review = self
                .diff_review(worktree, &selection.query, cancel)
                .map_err(|_| "The working diff could not be rechecked.")?;
            if review.selection_unavailable.is_some()
                || review.document.raw() != selection.reviewed_patch
            {
                return Err("The working diff changed. Review the selected lines again.".into());
            }
            Ok(review)
        };
        let review = recheck()?;
        let patch = review
            .document
            .discard_patch(&selection.lines)
            .map_err(|_| "The selected lines cannot be discarded independently.")?
            .ok_or("Select at least one changed line.")?;
        checked(self.local_command(
            root,
            &arguments(&["apply", "--check", "--whitespace=nowarn", "-"]),
            None,
            Some(patch.clone()),
            cancel,
        )?)?;
        let bytes = read_limited(&path, desktop_core::diff::MAX_BYTES as u64)?
            .ok_or("Could not read the original file for recovery.")?;
        let recovery = trash::save_backup(worktree, &change.path, &bytes)?;
        self.expect_local(worktree, expected, cancel)?;
        recheck()?;
        let retained = recovery.keep();
        let location = retained.join("original").display().to_string();
        let result = self
            .local_command(
                root,
                &arguments(&["apply", "--whitespace=nowarn", "-"]),
                None,
                Some(patch),
                cancel,
            )
            .and_then(checked);
        match result {
            Ok(_) => Ok(LocalOutcome::Applied(format!(
                "Discarded selected lines. Original file saved at {location}."
            ))),
            Err(error) => Ok(LocalOutcome::Inspect(format!(
                "{error} The original file is saved at {location}. Inspect the working file before retrying."
            ))),
        }
    }
}

pub(crate) fn validate_identity(name: &str, email: &str) -> Result<()> {
    let invalid = |value: &str| {
        value.trim().is_empty()
            || value
                .chars()
                .any(|character| character.is_control() || matches!(character, '<' | '>'))
    };
    if invalid(name)
        || invalid(email)
        || email.chars().any(char::is_whitespace)
        || !email.contains('@')
    {
        return Err("Enter a name and a valid email address.".into());
    }
    Ok(())
}

fn local_process_error(error: ProcessError) -> String {
    match error {
        ProcessError::Cancelled => {
            "Git was interrupted. Inspect the refreshed repository before retrying."
        }
        ProcessError::Timeout => "Git timed out. Inspect the refreshed repository before retrying.",
        _ => {
            "The Git process could not complete. Inspect the refreshed repository before retrying."
        }
    }
    .into()
}

fn reassociate_stash(worktree: &Worktree, id: &ObjectId, previous: &str, name: &str) -> Result<()> {
    let records = worktree.common_dir.join("desktop-native-stashes");
    if records.canonicalize().ok().as_ref() != Some(&records) {
        return Err("The native stash records directory changed.".into());
    }
    let path = records.join(id.as_str());
    let mut file = tempfile::NamedTempFile::new_in(&records)
        .map_err(|_| "Could not prepare a stash record.")?;
    file.write_all(name.as_bytes())
        .and_then(|()| file.as_file().sync_all())
        .map_err(|_| "Could not write the new stash association.")?;
    if read_limited(&path, 4096)?.as_deref() != Some(previous.as_bytes()) {
        return Err("The native stash association changed.".into());
    }
    file.persist(path)
        .map_err(|_| "Could not publish the new stash association.")?;
    Ok(())
}

fn object(bytes: &[u8], worktree: &Worktree) -> Result<ObjectId> {
    let bytes = parse::one_line(bytes, "object identity").map_err(|error| error.to_string())?;
    ObjectId::parse(bytes, worktree.object_format)
        .ok_or_else(|| "Git returned an invalid object identity.".into())
}

fn arguments(args: &[&str]) -> Vec<OsString> {
    args.iter().map(OsString::from).collect()
}

#[cfg(not(windows))]
fn git_index_argument(path: &Path) -> OsString {
    path.as_os_str().into()
}

#[cfg(windows)]
fn git_index_argument(path: &Path) -> OsString {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let path: Vec<_> = path.as_os_str().encode_wide().collect();
    let unc: Vec<_> = r"\\?\UNC\".encode_utf16().collect();
    let local: Vec<_> = r"\\?\".encode_utf16().collect();
    if let Some(path) = path.strip_prefix(unc.as_slice()) {
        let path: Vec<_> = r"\\".encode_utf16().chain(path.iter().copied()).collect();
        return OsString::from_wide(&path);
    }
    OsString::from_wide(path.strip_prefix(local.as_slice()).unwrap_or(&path))
}

fn checked(output: CommandOutput) -> Result<CommandOutput> {
    if output.status.success() {
        return Ok(output);
    }
    let diagnostics = String::from_utf8_lossy(&output.stderr);
    let diagnostics: String = diagnostics
        .chars()
        .filter(|character| *character == '\n' || !character.is_control())
        .take(2000)
        .collect();
    if diagnostics.trim().is_empty() {
        Err(format!(
            "Git stopped with exit status {}. Check hooks, signing and repository locks.",
            output
                .status
                .code()
                .map_or("unknown".into(), |code| code.to_string())
        ))
    } else {
        Err(format!("Git stopped. {}", diagnostics.trim()))
    }
}

fn read_limited(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    match path.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() <= limit => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        _ => return Err("The file is unavailable, too large or has an unsupported type.".into()),
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .map_err(|_| "Could not read the current file.")?;
    if bytes.len() as u64 > limit {
        return Err("The file exceeds the preview limit.".into());
    }
    Ok(Some(bytes))
}

fn escape_ignore(path: &str) -> String {
    let mut escaped = String::new();
    for character in path.chars() {
        if matches!(character, '\\' | '*' | '?' | '[' | ']' | '!' | '#' | ' ') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}
