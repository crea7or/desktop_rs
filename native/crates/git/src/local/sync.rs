use super::{
    NestedIdentity, Result, arguments, checked, git_index_argument, local_process_error, operation,
};
use crate::Git;
use desktop_core::{
    CancelToken, CommandOutput, LocalOutcome, MergeRelation, ObjectId, PullStrategy, PushRewrite,
    RemoteEndpoint, Status, SyncBranch, SyncKind, SyncReview, TransferStage, Worktree,
};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
};

impl Git {
    pub fn review_sync(
        &self,
        worktree: &Worktree,
        kind: SyncKind,
        requested_remote: Option<&str>,
        expected: &Status,
        cancel: &CancelToken,
    ) -> Result<SyncReview> {
        self.expect_local(worktree, expected, cancel)?;
        let inventory = self
            .remote_inventory(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let branch_remote = match &expected.branch {
            Some(branch) => {
                self.sync_config(worktree, &format!("branch.{branch}.remote"), false, cancel)?
            }
            None => None,
        };
        let remote = requested_remote
            .or(branch_remote.as_deref())
            .or_else(|| match inventory.remotes.as_slice() {
                [only] if kind != SyncKind::Pull => Some(only.name.as_str()),
                _ => None,
            })
            .ok_or(if kind.is_fetch() {
                "Choose a remote in Remotes before fetching."
            } else {
                "Configure an upstream for the current branch before pulling or pushing."
            })?;
        if !inventory.remotes.iter().any(|entry| entry.name == remote) {
            return Err("The selected remote is no longer configured.".into());
        }
        if inventory.remotes.iter().any(|entry| {
            entry
                .name
                .strip_prefix(remote)
                .is_some_and(|suffix| suffix.starts_with('/'))
                || remote
                    .strip_prefix(&entry.name)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        }) {
            return Err("These remote names share a tracking namespace. Review the repository's remote configuration.".into());
        }
        let prefix = format!("refs/remotes/{remote}/");
        let standard = format!("+refs/heads/*:{prefix}*");
        if self
            .sync_config(worktree, &format!("remote.{remote}.fetch"), true, cancel)?
            .as_deref()
            != Some(standard.as_str())
        {
            return Err("This preview requires the standard branch tracking refspec.".into());
        }
        let peer = self.sync_peer(worktree, remote, kind, cancel)?;
        let mut fetch_refs = Vec::new();
        let mut pull_strategy = None;
        let mut rewrite = None;
        let branch = if kind.is_fetch() {
            if let RemoteEndpoint::Disk(path) = &peer {
                let refs = self
                    .read(
                        path,
                        "remote branches",
                        &["for-each-ref", "--format=%(refname)", "refs/heads"],
                        cancel,
                    )
                    .map_err(|error| error.to_string())?;
                fetch_refs = self.sync_fetch_refs(worktree, remote, &refs, cancel)?;
            }
            None
        } else {
            let branch = expected
                .branch
                .as_deref()
                .ok_or("Switch to a local branch first.")?;
            let merge =
                self.sync_config(worktree, &format!("branch.{branch}.merge"), true, cancel)?;
            let publish = kind == SyncKind::Push && branch_remote.is_none() && merge.is_none();
            if expected.head.is_none()
                || (kind != SyncKind::PushTo
                    && !publish
                    && branch_remote.as_deref() != Some(remote))
            {
                return Err(
                    "Configure an upstream for the current branch before pulling or pushing."
                        .into(),
                );
            }
            let remote_ref = if publish {
                if self.sync_peer(worktree, remote, SyncKind::Fetch, cancel)? != peer {
                    return Err(
                        "Publishing requires fetch and push to use the same repository endpoint."
                            .into(),
                    );
                }
                format!("refs/heads/{branch}")
            } else if kind == SyncKind::PushTo {
                format!("refs/heads/{branch}")
            } else {
                merge.ok_or("The current branch has no upstream branch configured.")?
            };
            let name = remote_ref
                .strip_prefix("refs/heads/")
                .filter(|name| *name != "HEAD")
                .ok_or("Only remote branches can be synchronized in this preview.")?;
            let tracking_ref = format!("{prefix}{name}");
            self.expect_direct_sync_ref(&worktree.root, &tracking_ref, cancel)?;
            let mut prior_tracking_tip = None;
            if kind == SyncKind::Pull {
                pull_strategy = Some(self.pull_strategy(worktree, expected, branch, cancel)?);
                prior_tracking_tip =
                    self.sync_tip(worktree, &worktree.root, &tracking_ref, cancel)?;
            }
            let mut remote_tip = if let RemoteEndpoint::Disk(path) = &peer {
                self.expect_direct_sync_ref(path, &remote_ref, cancel)?;
                let tip = self.sync_tip(worktree, path, &remote_ref, cancel)?;
                validate_advertised_tip(kind, publish, &tip)?;
                tip
            } else {
                None
            };
            if kind == SyncKind::ForcePush {
                if worktree.shallow
                    || self.sync_peer(worktree, remote, SyncKind::Fetch, cancel)? != peer
                {
                    return Err("A reviewed force push needs complete local history and matching fetch and push endpoints.".into());
                }
                let tracking = self
                    .sync_tip(worktree, &worktree.root, &tracking_ref, cancel)?
                    .ok_or("Fetch the current remote tip before reviewing a force push.")?;
                if !peer.is_online() && remote_tip.as_ref() != Some(&tracking) {
                    return Err("The remote tip moved. Fetch before reviewing a force push.".into());
                }
                let head = expected
                    .head
                    .as_ref()
                    .ok_or("The local branch has no commits.")?;
                let range = format!("{}...{}", tracking.as_str(), head.as_str());
                let counts = self
                    .read(
                        &worktree.root,
                        "publication impact",
                        &["rev-list", "--left-right", "--count", &range, "--"],
                        cancel,
                    )
                    .map_err(|_| "Git could not calculate the publication impact.")?;
                let counts = std::str::from_utf8(&counts)
                    .map_err(|_| "Git returned invalid publication counts.")?;
                let mut counts = counts.split_ascii_whitespace();
                let incoming = counts
                    .next()
                    .and_then(|count| count.parse().ok())
                    .ok_or("Git returned invalid publication counts.")?;
                let outgoing = counts
                    .next()
                    .and_then(|count| count.parse().ok())
                    .ok_or("Git returned invalid publication counts.")?;
                if incoming == 0 || counts.next().is_some() {
                    return Err(
                        "This branch does not need a force push. Use Push to publish it.".into(),
                    );
                }
                remote_tip = Some(tracking);
                rewrite = Some(PushRewrite { incoming, outgoing });
            }
            Some(SyncBranch {
                remote_ref,
                tracking_ref,
                remote_tip,
                prior_tracking_tip,
                publish,
            })
        };
        self.expect_local(worktree, expected, cancel)?;
        Ok(SyncReview {
            kind,
            remote: remote.into(),
            peer,
            branch,
            fetch_refs,
            pull_strategy,
            rewrite,
        })
    }

    pub(super) fn synchronize(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &SyncReview,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        let mut current = match self.review_sync(
            worktree,
            review.kind,
            Some(&review.remote),
            expected,
            cancel,
        ) {
            Ok(current) if &current == review => current,
            Ok(_) => {
                return LocalOutcome::Refused(
                    "The remote route or reviewed branch changed. Review synchronization again."
                        .into(),
                );
            }
            Err(error) => return LocalOutcome::Refused(error),
        };
        if current.peer.is_online() {
            let inspection = if let Some(branch) = current.branch.as_mut() {
                self.peer_tip(
                    worktree,
                    (&current.peer, Some(&current.remote)),
                    &branch.remote_ref,
                    cancel,
                )
                .and_then(|tip| {
                    validate_advertised_tip(current.kind, branch.publish, &tip)?;
                    if current.kind == SyncKind::ForcePush && tip != branch.remote_tip {
                        return Err(
                            "The remote tip moved. Fetch and review the force push again.".into(),
                        );
                    }
                    branch.remote_tip = tip;
                    Ok(())
                })
            } else {
                self.online_refs(
                    worktree,
                    (&current.peer, Some(&current.remote)),
                    None,
                    cancel,
                )
                .and_then(|refs| {
                    let names = refs
                        .into_iter()
                        .flat_map(|(name, _)| name.into_bytes().into_iter().chain(*b"\n"))
                        .collect::<Vec<_>>();
                    current.fetch_refs =
                        self.sync_fetch_refs(worktree, &current.remote, &names, cancel)?;
                    Ok(())
                })
            };
            if let Err(error) =
                inspection.and_then(|()| self.expect_local(worktree, expected, cancel))
            {
                return LocalOutcome::Refused(error);
            }
        }
        let review = &current;
        let result = match (review.kind, &review.branch) {
            (kind, None) if kind.is_fetch() => {
                self.fetch_sync(worktree, review, cancel).and_then(|()| {
                    let count = review.fetch_refs.len();
                    let branches = if count == 1 { "branch" } else { "branches" };
                    let mut message = format!("Fetched {count} {branches} from {}.", review.remote);
                    if kind == SyncKind::FetchPrune {
                        let count = self.prune_tracking(worktree, review, cancel)?;
                        message.push_str(&format!(" Pruned {count} stale tracking refs."));
                    }
                    Ok(message)
                })
            }
            (SyncKind::Pull, Some(branch)) => {
                return self
                    .pull_sync(worktree, expected, review, branch, identity, cancel)
                    .unwrap_or_else(LocalOutcome::Inspect);
            }
            (kind, Some(branch)) if kind.is_push() => {
                return match self.push_sync(worktree, expected, review, branch, cancel) {
                    Ok(message) => LocalOutcome::Applied(message),
                    Err(PushFailure::Other(message)) => LocalOutcome::Inspect(message),
                    Err(PushFailure::Policy(policy)) => LocalOutcome::PushRejected {
                        policy,
                        committed: None,
                    },
                };
            }
            _ => return LocalOutcome::Refused("The synchronization review is incomplete.".into()),
        };
        match result {
            Ok(message) => LocalOutcome::Applied(message),
            Err(message) => LocalOutcome::Inspect(message),
        }
    }

    fn sync_fetch_refs(
        &self,
        worktree: &Worktree,
        remote: &str,
        refs: &[u8],
        cancel: &CancelToken,
    ) -> Result<Vec<String>> {
        let branches = refs
            .split(|byte| *byte == b'\n')
            .filter(|part| !part.is_empty())
            .map(|reference| {
                std::str::from_utf8(reference)
                    .ok()
                    .and_then(|reference| reference.strip_prefix("refs/heads/"))
                    .filter(|branch| *branch != "HEAD")
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        "Git returned a remote branch name this preview cannot track.".into()
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        let local_refs = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?;
        for branch in &branches {
            let target = format!("refs/remotes/{remote}/{branch}");
            match local_refs.iter().find(|reference| reference.name == target) {
                Some(reference) if reference.symbolic_target.is_none() => {}
                _ => self.expect_direct_sync_ref(&worktree.root, &target, cancel)?,
            }
        }
        Ok(branches)
    }

    pub(super) fn sync_config(
        &self,
        worktree: &Worktree,
        key: &str,
        require_single: bool,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let output = self
            .output(
                &worktree.root,
                "synchronization configuration",
                &[
                    "config",
                    "--includes",
                    "--null",
                    if require_single { "--get-all" } else { "--get" },
                    key,
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(None);
        }
        let value = output
            .stdout
            .strip_suffix(&[0])
            .filter(|value| !value.contains(&0))
            .and_then(|value| std::str::from_utf8(value).ok())
            .filter(|value| !value.chars().any(char::is_control));
        if !output.status.success() || value.is_none() {
            return Err("A synchronization setting is invalid or has multiple values.".into());
        }
        Ok(value.map(str::to_owned))
    }

    pub(super) fn sync_peer(
        &self,
        worktree: &Worktree,
        remote: &str,
        kind: SyncKind,
        cancel: &CancelToken,
    ) -> Result<RemoteEndpoint> {
        let mut args = vec!["remote", "get-url"];
        if kind.is_push() {
            args.extend(["--push", "--all"]);
        }
        args.extend(["--", remote]);
        let endpoint = self
            .read(&worktree.root, "effective remote route", &args, cancel)
            .map_err(|error| error.to_string())?;
        let raw = std::str::from_utf8(&endpoint)
            .ok()
            .and_then(|text| text.strip_suffix('\n'))
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
            .ok_or("Choose a remote with exactly one URL for this direction.")?;
        self.remote_endpoint(raw, Some(worktree), cancel)
    }

    pub(super) fn remote_endpoint(
        &self,
        raw: &str,
        worktree: Option<&Worktree>,
        cancel: &CancelToken,
    ) -> Result<RemoteEndpoint> {
        if raw.starts_with("https://") || raw.starts_with("ssh://") {
            return online_endpoint(raw);
        }
        if scp_endpoint(raw) {
            return Ok(RemoteEndpoint::Ssh(raw.into()));
        }
        let path = if raw.starts_with("file://") {
            url::Url::parse(raw)
                .ok()
                .filter(|url| {
                    url.host_str().is_none_or(|host| host == "localhost")
                        && url.username().is_empty()
                        && url.password().is_none()
                        && url.query().is_none()
                        && url.fragment().is_none()
                })
                .and_then(|url| url.to_file_path().ok())
        } else {
            Some(PathBuf::from(raw))
        }
        .filter(|path| direct_disk_path(path))
        .ok_or("Use an HTTPS or SSH URL, or an absolute path to a local bare Git repository.")?;
        let peer = self.bare_local_peer(&path, cancel)?;
        if worktree.is_some_and(|worktree| peer == worktree.common_dir) {
            return Err("The destination must be separate from the current repository.".into());
        }
        Ok(RemoteEndpoint::Disk(peer))
    }

    pub(super) fn bare_local_peer(&self, path: &Path, cancel: &CancelToken) -> Result<PathBuf> {
        let peer = path
            .canonicalize()
            .ok()
            .filter(|resolved| {
                direct_disk_path(path) && direct_disk_path(resolved) && resolved.is_dir()
            })
            .ok_or("The absolute local repository path is unavailable.")?;
        if self
            .read(
                &peer,
                "remote repository layout",
                &["rev-parse", "--is-bare-repository"],
                cancel,
            )
            .ok()
            .as_deref()
            != Some(b"true\n")
            || self
                .git_path(&peer, "--absolute-git-dir", cancel)
                .ok()
                .as_ref()
                != Some(&peer)
        {
            return Err(
                "The destination must be a separate bare repository at the reviewed path.".into(),
            );
        }
        Ok(peer)
    }

    fn expect_direct_sync_ref(
        &self,
        directory: &Path,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<()> {
        let result = self
            .output(
                directory,
                "synchronization ref type",
                &["symbolic-ref", "--quiet", reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if result.status.code() != Some(1) {
            return Err("Synchronization requires direct branch refs.".into());
        }
        Ok(())
    }

    fn sync_tip(
        &self,
        worktree: &Worktree,
        directory: &Path,
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<Option<ObjectId>> {
        let result = self
            .output(
                directory,
                "synchronization branch tip",
                &["rev-parse", "--verify", "--quiet", reference],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if result.status.code() == Some(1) && result.stdout.is_empty() {
            return Ok(None);
        }
        if !result.status.success() {
            return Err("Git could not inspect the synchronization branch.".into());
        }
        super::object(&result.stdout, worktree).map(Some)
    }

    pub(super) fn peer_tip(
        &self,
        worktree: &Worktree,
        target: (&RemoteEndpoint, Option<&str>),
        reference: &str,
        cancel: &CancelToken,
    ) -> Result<Option<ObjectId>> {
        match target.0 {
            RemoteEndpoint::Disk(path) => self.sync_tip(worktree, path, reference, cancel),
            _ => Ok(self
                .online_refs(worktree, target, Some(reference), cancel)?
                .into_iter()
                .find_map(|(name, tip)| (name == reference).then_some(tip))),
        }
    }

    fn online_refs(
        &self,
        worktree: &Worktree,
        target: (&RemoteEndpoint, Option<&str>),
        reference: Option<&str>,
        cancel: &CancelToken,
    ) -> Result<Vec<(String, ObjectId)>> {
        let mut args = arguments(&["ls-remote", "--refs"]);
        match reference {
            Some(name) if name.starts_with("refs/tags/") => args.push("--tags".into()),
            Some(name) if name.starts_with("refs/pull/") => {}
            _ => args.push("--branches".into()),
        }
        let trailing = reference
            .map(OsString::from)
            .into_iter()
            .collect::<Vec<_>>();
        let output =
            self.transport_command(&worktree.root, target, &args, &trailing, None, cancel)?;
        if !output.status.success() {
            return Err(transport_failure(
                &output,
                "Git could not read branches from the remote.",
            ));
        }
        output
            .stdout
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                let line = std::str::from_utf8(line)
                    .map_err(|_| "Git returned an invalid remote branch.")?;
                let (tip, name) = line
                    .split_once('\t')
                    .filter(|(_, name)| {
                        (name.starts_with("refs/heads/")
                            || name.starts_with("refs/tags/")
                            || (name.starts_with("refs/pull/") && reference == Some(*name)))
                            && !name.chars().any(char::is_control)
                    })
                    .ok_or("Git returned an invalid remote branch.")?;
                let tip = ObjectId::parse(tip.as_bytes(), worktree.object_format)
                    .ok_or("Git returned an invalid remote object identity.")?;
                Ok((name.into(), tip))
            })
            .collect()
    }

    pub fn has_unpushed_tags(
        &self,
        worktree: &Worktree,
        review: &SyncReview,
        cancel: &CancelToken,
    ) -> Result<bool> {
        self.tag_differences(worktree, &review.remote, &review.peer, cancel)
            .map(|tags| !tags.is_empty())
    }

    pub fn pending_tags(
        &self,
        worktree: &Worktree,
        remote: &str,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::PendingTag>> {
        let peer = self.sync_peer(worktree, remote, SyncKind::Push, cancel)?;
        self.tag_differences(worktree, remote, &peer, cancel)
    }

    fn tag_differences(
        &self,
        worktree: &Worktree,
        remote: &str,
        peer: &RemoteEndpoint,
        cancel: &CancelToken,
    ) -> Result<Vec<desktop_core::PendingTag>> {
        let args = &[
            "for-each-ref",
            "--format=%(objectname)%09%(refname)",
            "refs/tags",
        ];
        let local: Vec<_> = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|reference| {
                reference.name.starts_with("refs/tags/") && reference.symbolic_target.is_none()
            })
            .collect();
        if local.is_empty() {
            return Ok(Vec::new());
        }
        let advertised = match peer {
            RemoteEndpoint::Disk(path) => self
                .read(path, "remote tags", args, cancel)
                .map_err(|error| error.to_string())?,
            _ => {
                let output = self.transport_command(
                    &worktree.root,
                    (peer, Some(remote)),
                    &arguments(&["ls-remote", "--refs", "--tags"]),
                    &[],
                    None,
                    cancel,
                )?;
                if !output.status.success() {
                    return Err(transport_failure(
                        &output,
                        "Git could not check the remote's tags.",
                    ));
                }
                output.stdout
            }
        };
        let remote = advertised
            .split(|&byte| byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                let split = line
                    .iter()
                    .position(|&byte| byte == b'\t')
                    .ok_or("Git returned a malformed remote tag.")?;
                let tip = ObjectId::parse(&line[..split], worktree.object_format)
                    .ok_or("Git returned an invalid remote tag object.")?;
                Ok::<_, String>((&line[split + 1..], tip))
            })
            .collect::<Result<std::collections::HashMap<_, _>>>()?;
        Ok(local
            .into_iter()
            .filter_map(|tag| {
                let remote_tip = remote.get(tag.name.as_bytes()).cloned();
                (remote_tip.as_ref() != Some(&tag.object))
                    .then_some(desktop_core::PendingTag { tag, remote_tip })
            })
            .collect())
    }

    pub(super) fn pull_strategy(
        &self,
        worktree: &Worktree,
        expected: &Status,
        branch: &str,
        cancel: &CancelToken,
    ) -> Result<PullStrategy> {
        if !expected.changes.is_empty() {
            return Err("Commit or stash working and staged changes before pulling.".into());
        }
        if self
            .sync_config(
                worktree,
                &format!("branch.{branch}.mergeoptions"),
                false,
                cancel,
            )?
            .is_some()
        {
            return Err("Custom branch merge options require a separate merge workflow.".into());
        }
        let ff = self.sync_config(worktree, "pull.ff", false, cancel)?;
        let only = ff.as_deref() == Some("only");
        let no_fast_forward = match ff.as_deref().map(str::to_ascii_lowercase).as_deref() {
            None | Some("true" | "yes" | "on" | "1" | "") => false,
            Some("only") if only => false,
            Some("false" | "no" | "off" | "0") => true,
            _ => return Err("Git's pull.ff must be a boolean or only.".into()),
        };
        let rebase =
            match self.sync_config(worktree, &format!("branch.{branch}.rebase"), false, cancel)? {
                Some(value) => Some(value),
                None => self.sync_config(worktree, "pull.rebase", false, cancel)?,
            };
        let rebase = rebase.as_deref().map(str::to_ascii_lowercase);
        match rebase.as_deref() {
            Some(
                "false" | "no" | "off" | "0" | "true" | "yes" | "on" | "1" | "" | "merges" | "m"
                | "interactive" | "i",
            )
            | None
                if only =>
            {
                Ok(PullStrategy::FastForwardOnly)
            }
            None | Some("false" | "no" | "off" | "0") => {
                Ok(PullStrategy::Merge { no_fast_forward })
            }
            Some("true" | "yes" | "on" | "1" | "") => Ok(PullStrategy::Rebase),
            Some("interactive" | "i") => Ok(PullStrategy::InteractiveRebase),
            Some("merges" | "m") => Ok(PullStrategy::PreserveMerges),
            _ => Err("Git's pull.rebase or branch rebase setting is invalid.".into()),
        }
    }

    pub(super) fn transport_command(
        &self,
        root: &Path,
        target: (&RemoteEndpoint, Option<&str>),
        args: &[OsString],
        trailing: &[OsString],
        input: Option<Vec<u8>>,
        cancel: &CancelToken,
    ) -> Result<CommandOutput> {
        let (peer, remote) = target;
        let unique = tempfile::Builder::new()
            .prefix("desktop-native-peer-")
            .rand_bytes(20)
            .tempdir()
            .map_err(|_| "Could not prepare an isolated Git transport address.")?;
        let token = unique
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("The isolated Git transport address is unavailable.")?;
        // This exact per-operation rewrite pins Git to the reviewed URL.
        // Without the rewrite, the synthetic protocol is denied by the policy below.
        let locator = format!("desktop-native-local::{token}");
        let (url, protocol) = match peer {
            RemoteEndpoint::Disk(path) => (
                url::Url::from_file_path(PathBuf::from(git_index_argument(path)))
                    .map_err(
                        |_| "Could not represent the reviewed local repository as a file URL.",
                    )?
                    .as_str()
                    .replace('=', "%3D"),
                "file",
            ),
            RemoteEndpoint::Https(address) => (address.clone(), "https"),
            RemoteEndpoint::Ssh(address) => (address.clone(), "ssh"),
        };
        let mut pinned = arguments(&["-c"]);
        pinned.push(format!("url.{url}.insteadOf={locator}").into());
        pinned.extend(arguments(&[
            "-c",
            &format!("url.{url}.pushInsteadOf={locator}"),
        ]));
        // Git's pre-push hook receives the command's remote name. Give it a valid
        // operation-local name so Git LFS and other hooks can resolve the pinned URL.
        let command_remote = if args.first().is_some_and(|argument| argument == "push") {
            pinned.extend(arguments(&["-c", &format!("remote.{token}.url={locator}")]));
            token.into()
        } else {
            locator.into()
        };
        let fixed = cancel.pinned_credential();
        if let Some((address, _)) = fixed
            && (protocol != "https" || address != url)
        {
            return Err(
                "The tutorial credential is scoped to the reviewed HTTPS repository.".into(),
            );
        }
        let credential_tool = if fixed.is_some() {
            Some("native".into())
        } else if peer.is_online() && remote.is_some() {
            self.transport_setting(root, "desktop-native.credentialHelper", true, cancel)?
        } else {
            None
        };
        let manager = protocol == "https" && credential_tool.as_deref() == Some("manager");
        let native = protocol == "https"
            && (credential_tool.as_deref() == Some("native")
                || (remote.is_none() && cancel.native_clone_credentials()));
        let binding = if native {
            Some(self.credentials.ok_or(
                "The native credential broker is unavailable on this host.",
            )?(&url, token, cancel)?)
        } else {
            None
        };
        if let Some(binding) = &binding {
            pinned.extend(credential_helper_arguments(binding.as_ref(), &url));
        }
        if let Some((_, credential)) = fixed {
            pinned.extend(arguments(&[
                "-c",
                "http.extraHeader=",
                "-c",
                &format!("http.{url}.extraHeader="),
                "-c",
                &format!("credential.{url}.username={}", credential.account),
            ]));
        }
        let askpass = if cancel.is_foreground_transfer()
            && credential_tool.as_deref() == Some("askpass")
        {
            Some(self.transport_setting(root, "core.askPass", false, cancel)?
                .map(PathBuf::from).filter(|program| program.is_absolute() && program.is_file())
                .ok_or("Configure an absolute core.askPass executable, or choose another authentication mode.")?)
        } else {
            None
        };
        let interactive = askpass.is_some() || (manager && cancel.is_foreground_transfer());
        if peer.is_online() {
            pinned.extend(arguments(&[
                "-c",
                if interactive {
                    "credential.interactive=true"
                } else {
                    "credential.interactive=false"
                },
            ]));
        }
        if manager {
            pinned.extend(arguments(&[
                "-c",
                "credential.helper=",
                "-c",
                "credential.helper=manager",
            ]));
        }
        if protocol == "https" {
            pinned.extend(arguments(&[
                "-c",
                &format!("http.{url}.sslVerify=true"),
                "-c",
                &format!("http.{url}.followRedirects=false"),
                "-c",
                "http.proxySSLVerify=true",
            ]));
        }
        pinned.extend_from_slice(args);
        pinned.push("--".into());
        pinned.push(command_remote);
        pinned.extend_from_slice(trailing);
        let mut spec = self.local_spec(root, &pinned, None, input, &[]);
        spec.timeout = if args.first().is_some_and(|command| command == "ls-remote") {
            std::time::Duration::from_secs(if native && cancel.is_foreground_transfer() {
                120
            } else {
                45
            })
        } else {
            std::time::Duration::from_secs(900)
        };
        for (key, value) in &mut spec.environment {
            if key == "GIT_ALLOW_PROTOCOL" {
                *value = protocol.into();
            }
        }
        spec.environment
            .push(("GIT_LFS_SKIP_SMUDGE".into(), "1".into()));
        if let Some(binding) = &binding {
            spec.environment.push((
                "GIT_DESKTOP_NATIVE_CREDENTIAL_PIPE".into(),
                binding.pipe_name().into(),
            ));
        }
        if peer.is_online() {
            spec.environment.extend([
                (
                    "GCM_INTERACTIVE".into(),
                    if manager && interactive {
                        "Auto"
                    } else {
                        "Never"
                    }
                    .into(),
                ),
                ("SSH_ASKPASS_REQUIRE".into(), "never".into()),
            ]);
            spec.environment.push((
                "GIT_ASKPASS".into(),
                askpass
                    .as_ref()
                    .map(|program| program.as_os_str().to_owned())
                    .unwrap_or_default(),
            ));
        }
        if protocol == "ssh" {
            let ssh = if remote.is_some()
                && self
                    .transport_setting(root, "desktop-native.sshClient", true, cancel)?
                    .as_deref()
                    == Some("windows")
            {
                windows_ssh_command()?
            } else {
                "ssh".into()
            };
            let batch = if let Some(askpass) = askpass {
                spec.environment
                    .retain(|(key, _)| key != "SSH_ASKPASS_REQUIRE");
                spec.environment
                    .push(("SSH_ASKPASS_REQUIRE".into(), "force".into()));
                spec.environment
                    .push(("SSH_ASKPASS".into(), askpass.into_os_string()));
                "no"
            } else {
                "yes"
            };
            let trust = if remote.is_some() {
                self.ssh_trust_option(root, cancel)?.unwrap_or_default()
            } else {
                String::new()
            };
            spec.environment.push((
                "GIT_SSH_COMMAND".into(),
                format!("{ssh} -oBatchMode={batch} -oNumberOfPasswordPrompts=1 -oStrictHostKeyChecking=yes -oUpdateHostKeys=no -oControlMaster=no -oControlPath=none{trust}").into(),
            ));
            spec.environment
                .push(("GIT_SSH_VARIANT".into(), "ssh".into()));
        }
        if protocol == "https" {
            self.configure_transport_proxy(root, &url, remote, &mut spec, cancel)?;
        }
        let mut progress = GitProgress::default();
        self.process
            .run_with_diagnostics(&spec, cancel, &mut |chunk| {
                progress.ingest(chunk, cancel);
            })
            .map_err(local_process_error)
    }

    fn transport_setting(
        &self,
        root: &Path,
        key: &str,
        local: bool,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let output = self
            .output(
                root,
                "repository transport settings",
                &[
                    "config",
                    if local { "--local" } else { "--includes" },
                    "--null",
                    "--get",
                    key,
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if output.status.code() == Some(1) && output.stdout.is_empty() && output.stderr.is_empty() {
            return Ok(None);
        }
        if output.status.success()
            && let Some(value) = output
                .stdout
                .strip_suffix(&[0])
                .and_then(|value| std::str::from_utf8(value).ok())
            && !value.chars().any(char::is_control)
        {
            return Ok(Some(value.into()));
        }
        Err("Git could not read the transport preference.".into())
    }

    fn configure_transport_proxy(
        &self,
        root: &Path,
        url: &str,
        remote: Option<&str>,
        spec: &mut desktop_core::CommandSpec,
        cancel: &CancelToken,
    ) -> Result<()> {
        let read = |args: &[&str]| -> Result<Option<String>> {
            let output = self
                .output(root, "Git proxy configuration", args, cancel)
                .map_err(|error| error.to_string())?;
            if output.status.code() == Some(1)
                && output.stdout.is_empty()
                && output.stderr.is_empty()
            {
                return Ok(None);
            }
            if !output.status.success() {
                return Err("Git could not read the proxy settings.".into());
            }
            std::str::from_utf8(&output.stdout)
                .ok()
                .and_then(|value| value.strip_suffix('\0'))
                .filter(|value| !value.chars().any(char::is_control))
                .map(|value| Some(value.to_owned()))
                .ok_or_else(|| "Git returned an unsupported proxy setting.".into())
        };
        let mut overrides = Vec::new();
        if let Some(remote) = remote {
            for (setting, config) in [("proxy", "proxy"), ("proxyAuthMethod", "proxyAuthMethod")] {
                if let Some(value) = read(&[
                    "config",
                    "--null",
                    "--get",
                    &format!("remote.{remote}.{setting}"),
                ])? {
                    overrides.push((format!("http.{url}.{config}"), value));
                }
            }
        }
        if !overrides.iter().any(|(key, _)| key.ends_with(".proxy"))
            && let Some(resolve) = self.proxy
            && read(&["config", "--null", "--get-urlmatch", "http.proxy", url])?.is_none()
            && !["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"]
                .iter()
                .any(|name| std::env::var_os(name).is_some())
            && let Some(value) = resolve(url)?
        {
            overrides.push((format!("http.{url}.proxy"), value));
        }
        if !overrides.is_empty() {
            spec.environment.push((
                "GIT_CONFIG_COUNT".into(),
                overrides.len().to_string().into(),
            ));
            for (index, (key, value)) in overrides.into_iter().enumerate() {
                spec.environment
                    .push((format!("GIT_CONFIG_KEY_{index}").into(), key.into()));
                spec.environment
                    .push((format!("GIT_CONFIG_VALUE_{index}").into(), value.into()));
            }
        }
        Ok(())
    }

    fn fetch_sync(
        &self,
        worktree: &Worktree,
        review: &SyncReview,
        cancel: &CancelToken,
    ) -> Result<()> {
        let mut input = String::new();
        if let Some(branch) = &review.branch {
            input.push_str(&format!("+{}:{}\n", branch.remote_ref, branch.tracking_ref));
        } else {
            for name in &review.fetch_refs {
                input.push_str(&format!(
                    "+refs/heads/{name}:refs/remotes/{}/{name}\n",
                    review.remote
                ));
            }
        }
        if input.is_empty() {
            return Ok(());
        }
        let args = arguments(&[
            "fetch",
            "--progress",
            "--atomic",
            "--no-tags",
            "--no-prune",
            "--no-prune-tags",
            "--no-recurse-submodules",
            // The time of FETCH_HEAD is the "Last fetched" time, as in Desktop.
            "--write-fetch-head",
            "--no-auto-maintenance",
            "--refmap=",
            "--stdin",
        ]);
        let result = self.transport_command(
            &worktree.root,
            (&review.peer, Some(&review.remote)),
            &args,
            &[],
            Some(input.into_bytes()),
            cancel,
        )?;
        if !result.status.success() {
            return Err(transport_failure(
                &result,
                "Git did not complete the fetch. Review the remote configuration and refreshed tracking refs.",
            ));
        }
        Ok(())
    }

    fn prune_tracking(
        &self,
        worktree: &Worktree,
        review: &SyncReview,
        cancel: &CancelToken,
    ) -> Result<usize> {
        let prefix = format!("refs/remotes/{}/", review.remote);
        let advertised = review
            .fetch_refs
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>();
        let refs = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?;
        let stale = refs
            .iter()
            .filter(|reference| {
                reference.symbolic_target.is_none()
                    && reference
                        .name
                        .strip_prefix(&prefix)
                        .is_some_and(|name| name != "HEAD" && !advertised.contains(name))
            })
            .collect::<Vec<_>>();
        if !stale.is_empty() {
            use std::fmt::Write as _;
            let mut transaction = String::from("start\n");
            for reference in &stale {
                let _ = writeln!(
                    transaction,
                    "option no-deref\ndelete {} {}",
                    reference.name,
                    reference.object.as_str()
                );
            }
            transaction.push_str("prepare\ncommit\n");
            self.local_command(&worktree.root, &arguments(&["update-ref", "--stdin", "-m", "Desktop Native: prune tracking branches"]),
                None, Some(transaction.into_bytes()), cancel).and_then(checked)
                .map_err(|_| "Fetch finished. The prune transaction could not be verified. Inspect the refreshed tracking refs.")?;
        }
        Ok(stale.len())
    }

    fn pull_sync(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &SyncReview,
        branch: &SyncBranch,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let old = expected
            .head
            .as_ref()
            .ok_or("There is no local branch tip.")?;
        let tip = branch
            .remote_tip
            .as_ref()
            .ok_or("There is no reviewed remote tip.")?;
        if review
            .pull_strategy
            .and_then(PullStrategy::rebase_mode)
            .is_some()
            && let Some(previous) = &branch.prior_tracking_tip
            && previous != tip
        {
            self.retain_previous_upstream(worktree, previous, cancel)?;
        }
        self.fetch_sync(worktree, review, cancel)?;
        let current = self
            .status(worktree, cancel)
            .map_err(|error| error.to_string())?;
        if current.head.as_ref() != Some(old)
            || current.branch != expected.branch
            || !current.changes.is_empty()
            || operation(worktree).is_some()
            || self
                .sync_tip(worktree, &worktree.root, &branch.tracking_ref, cancel)?
                .as_ref()
                != Some(tip)
        {
            return Err("Fetched tracking refs. The branch, worktree or upstream moved during review. Review the pull again.".into());
        }
        let strategy = self.pull_strategy(
            worktree,
            &current,
            expected
                .branch
                .as_deref()
                .ok_or("Switch to a branch first.")?,
            cancel,
        )?;
        if Some(strategy) != review.pull_strategy {
            return Err(
                "Fetched tracking refs. Pull configuration changed. Review the pull again.".into(),
            );
        }
        let source = self
            .refs(worktree, cancel)
            .map_err(|error| error.to_string())?
            .into_iter()
            .find(|reference| {
                reference.name == branch.tracking_ref
                    && reference.object == *tip
                    && reference.symbolic_target.is_none()
            })
            .ok_or("The fetched branch no longer matches the reviewed upstream.")?;
        let merge = self.review_merge(worktree, &source, &current, cancel)?;
        if merge.relation == MergeRelation::UpToDate {
            return Ok(LocalOutcome::Applied(
                "Local branch already contains the reviewed upstream commit.".into(),
            ));
        }
        if (merge.relation == MergeRelation::FastForward
            || matches!(strategy, PullStrategy::Merge { .. }))
            && self.check_checkout_filters(worktree, &merge.base, tip, true, cancel)?
        {
            // Only one side may change the links. The upstream tree then
            // identifies the exact nested targets even for a true merge.
            if merge.relation == MergeRelation::Diverged {
                self.check_pull_paths(worktree, &merge.base, old, cancel)?;
            }
            let no_fast_forward = strategy
                == (PullStrategy::Merge {
                    no_fast_forward: true,
                });
            if let Some(result) = self.pull_initialized_submodules(
                worktree,
                &current,
                &merge,
                no_fast_forward,
                identity,
                cancel,
            )? {
                return Ok(result);
            }
        }
        if merge.relation == MergeRelation::Diverged {
            match strategy {
                PullStrategy::FastForwardOnly => {
                    return Err("Fetched tracking refs. The branches have diverged and this pull requires a fast-forward.".into());
                }
                PullStrategy::Rebase
                | PullStrategy::InteractiveRebase
                | PullStrategy::PreserveMerges => {
                    self.check_checkout_filters(worktree, &merge.base, tip, true, cancel)?;
                    self.check_pull_paths(worktree, &merge.base, old, cancel)?;
                    let mode = strategy.rebase_mode();
                    let rebase =
                        self.review_rebase_with_policy(worktree, &source, &current, mode, cancel)?;
                    if strategy == PullStrategy::InteractiveRebase {
                        let mut args = vec![
                            "log",
                            "--no-walk=unsorted",
                            "--no-show-signature",
                            "--format=%H%x09%s",
                        ];
                        args.extend(rebase.commits.iter().map(ObjectId::as_str));
                        args.push("--");
                        let output = self
                            .read(
                                &worktree.root,
                                "read interactive rebase summaries",
                                &args,
                                cancel,
                            )
                            .map_err(|error| error.to_string())?;
                        let output = String::from_utf8_lossy(&output);
                        let rows: std::collections::HashMap<_, _> = output
                            .lines()
                            .filter_map(|line| line.split_once('\t'))
                            .collect();
                        let summaries = rebase
                            .commits
                            .iter()
                            .map(|commit| {
                                rows.get(commit.as_str()).copied().unwrap_or("").to_owned()
                            })
                            .collect();
                        return Ok(LocalOutcome::ReviewPullRebase(Box::new(
                            desktop_core::PullRebaseReview {
                                source,
                                expected: current,
                                review: rebase,
                                summaries,
                            },
                        )));
                    }
                    if let Some(result) = self.rebase_initialized_submodules(
                        worktree, &current, &rebase, identity, cancel,
                    )? {
                        return Ok(result);
                    }
                    return Ok(self.run_rebase_with_policy(
                        worktree, &current, &source, &rebase, mode, cancel,
                    ));
                }
                PullStrategy::Merge { .. } => {
                    self.check_pull_paths(worktree, &merge.base, old, cancel)?;
                }
            }
        }
        Ok(self.run_merge_with_policy(
            worktree,
            &current,
            &merge,
            strategy
                == PullStrategy::Merge {
                    no_fast_forward: true,
                },
            cancel,
        ))
    }

    fn retain_previous_upstream(
        &self,
        worktree: &Worktree,
        previous: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<()> {
        let name = format!("refs/desktop-native/published/{}", previous.as_str());
        self.expect_direct_sync_ref(&worktree.root, &name, cancel)?;
        let known = self.sync_tip(worktree, &worktree.root, &name, cancel)?;
        if known.as_ref() == Some(previous) {
            return Ok(());
        }
        let zero = "0".repeat(previous.as_str().len());
        self.local_command(
            &worktree.root,
            &arguments(&["update-ref", "--no-deref", &name, previous.as_str(), &zero]),
            None,
            None,
            cancel,
        )
        .and_then(checked)
        .map(|_| ())
        .map_err(|_| {
            "Git could not retain the previous upstream. Inspect the branch before rebasing.".into()
        })
    }

    pub(super) fn check_pull_paths(
        &self,
        worktree: &Worktree,
        from: &ObjectId,
        to: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<()> {
        self.check_checkout_filters(worktree, from, to, false, cancel)
            .map(|_| ())
    }

    pub(super) fn check_checkout_filters(
        &self,
        worktree: &Worktree,
        from: &ObjectId,
        to: &ObjectId,
        allow_gitlinks: bool,
        cancel: &CancelToken,
    ) -> Result<bool> {
        let changes = self
            .read(
                &worktree.root,
                "pull paths",
                &[
                    "diff-tree",
                    "--no-commit-id",
                    "--no-renames",
                    "--ignore-submodules=none",
                    "--raw",
                    "-r",
                    "-z",
                    from.as_str(),
                    to.as_str(),
                ],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if changes.is_empty() {
            return Ok(false);
        }
        let records = changes
            .strip_suffix(&[0])
            .ok_or("Git returned incomplete pull paths.")?
            .split(|byte| *byte == 0);
        let mut paths = Vec::new();
        let mut gitlinks = false;
        let mut records = records;
        while let Some(change) = records.next() {
            let mut fields = change.split(|byte| *byte == b' ');
            let gitlink = fields.next() == Some(b":160000") || fields.next() == Some(b"160000");
            if gitlink && !allow_gitlinks {
                return Err("Fetched tracking refs. This integration changes a submodule pointer and needs a recursive fast-forward.".into());
            }
            gitlinks |= gitlink;
            let path = records
                .next()
                .filter(|path| !path.is_empty())
                .ok_or("Git returned an incomplete pull path.")?;
            paths.extend_from_slice(path);
            paths.push(0);
        }
        let source = format!("--source={}", to.as_str());
        let attributes = self
            .output_with_input(
                &worktree.root,
                "pull attributes",
                &["check-attr", &source, "--stdin", "-z", "filter"],
                Some(paths),
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !attributes.status.success() {
            return Err(
                "Fetched tracking refs. Git could not verify filters for the proposed checkout."
                    .into(),
            );
        }
        let fields = attributes
            .stdout
            .strip_suffix(&[0])
            .ok_or("Git returned incomplete attributes for the proposed checkout.")?
            .split(|byte| *byte == 0)
            .collect::<Vec<_>>();
        let (fields, remaining) = fields.as_chunks::<3>();
        if !remaining.is_empty() {
            return Err("Git returned incomplete attributes for the proposed checkout.".into());
        }
        if fields.iter().any(|field| field[2] == b"lfs") {
            return Err("Fetched tracking refs. The proposed checkout contains Git LFS changes and needs a qualified LFS workflow.".into());
        }
        Ok(gitlinks)
    }

    fn push_sync(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &SyncReview,
        branch: &SyncBranch,
        cancel: &CancelToken,
    ) -> std::result::Result<String, PushFailure> {
        let head = expected
            .head
            .as_ref()
            .ok_or("There is no local commit to push.")?;
        let mut args = arguments(&[
            "push",
            "--progress",
            "--porcelain",
            "--no-force",
            "--no-follow-tags",
            "--no-mirror",
            "--recurse-submodules=no",
        ]);
        if review.kind == SyncKind::ForcePush {
            let tip = branch
                .remote_tip
                .as_ref()
                .ok_or("The force-push lease was not reviewed.")?;
            args.push(format!("--force-with-lease={}:{}", branch.remote_ref, tip.as_str()).into());
        } else if branch.remote_tip.is_none() {
            // An empty expected value permits creation only while the ref is absent.
            args.push(format!("--force-with-lease={}:", branch.remote_ref).into());
        }
        let refspec = format!("{}:{}", head.as_str(), branch.remote_ref).into();
        let result = self.transport_command(
            &worktree.root,
            (&review.peer, Some(&review.remote)),
            &args,
            &[refspec],
            None,
            cancel,
        );
        let verify = cancel.for_verification();
        let observed = self.peer_tip(
            worktree,
            (&review.peer, Some(&review.remote)),
            &branch.remote_ref,
            &verify,
        );
        let reached = observed
            .as_ref()
            .is_ok_and(|tip| tip.as_ref() == Some(head));
        let confirmed = result.as_ref().is_ok_and(|output| output.status.success());
        if !reached {
            let rejected = result.as_ref().is_ok_and(|out| {
                out.stdout
                    .split(|byte| *byte == b'\n')
                    .any(|line| line.starts_with(b"!\t"))
            });
            let unchanged = observed.as_ref().is_ok_and(|tip| tip == &branch.remote_tip);
            if unchanged
                && let Ok(output) = &result
                && !output.status.success()
            {
                if review.peer.is_online()
                    && let Some(kind) = classify_push_policy(&output.stderr)
                    && let Some(branch) = branch.remote_ref.strip_prefix("refs/heads/")
                {
                    return Err(PushFailure::Policy(desktop_core::PushPolicyRejection {
                        kind,
                        remote: review.remote.clone(),
                        address: review.peer.display().into_owned(),
                        branch: branch.into(),
                        tip: head.clone(),
                    }));
                }
                return Err(if rejected {
                    "Git rejected the push. The reviewed destination tip is unchanged.".into()
                } else {
                    transport_failure(
                        output,
                        "Git reported a push failure. The destination is unchanged. Check the remote settings and any pre-push hook.",
                    ).into()
                });
            }
            return Err(
                "The push outcome needs inspection. Refresh the remote before trying again.".into(),
            );
        }
        let mut message = if confirmed {
            format!("Pushed {} to {}.", head.short(), review.remote)
        } else {
            format!(
                "The destination contains {}. Git's push result was unavailable.",
                head.short()
            )
        };
        if self
            .sync_peer(worktree, &review.remote, SyncKind::Fetch, &verify)
            .as_ref()
            == Ok(&review.peer)
        {
            let refresh = self
                .expect_direct_sync_ref(&worktree.root, &branch.tracking_ref, &verify)
                .and_then(|()| {
                    self.sync_tip(worktree, &worktree.root, &branch.tracking_ref, &verify)
                })
                .and_then(|previous| {
                    // A tracking ref that changed independently since local review
                    // should be reconciled by a separate Fetch.
                    if previous.is_some()
                        && previous != branch.remote_tip
                        && previous.as_ref() != Some(head)
                    {
                        return Err("The local tracking ref changed.".into());
                    }
                    checked(self.local_command(
                        &worktree.root,
                        &arguments(&[
                            "update-ref",
                            "--no-deref",
                            "-m",
                            "Desktop Native: verified push",
                            &branch.tracking_ref,
                            head.as_str(),
                            previous.as_ref().map_or("", ObjectId::as_str),
                        ]),
                        None,
                        None,
                        &verify,
                    )?)?;
                    if branch.publish {
                        let name = expected
                            .branch
                            .as_deref()
                            .ok_or("The local branch is unavailable.")?;
                        let current = self
                            .status(worktree, &verify)
                            .map_err(|error| error.to_string())?;
                        if current.branch != expected.branch
                            || current.head != expected.head
                            || self
                                .sync_config(
                                    worktree,
                                    &format!("branch.{name}.remote"),
                                    false,
                                    &verify,
                                )?
                                .is_some()
                            || self
                                .sync_config(
                                    worktree,
                                    &format!("branch.{name}.merge"),
                                    true,
                                    &verify,
                                )?
                                .is_some()
                        {
                            return Err(
                                "The local branch or its upstream configuration changed.".into()
                            );
                        }
                        checked(self.local_command(
                            &worktree.root,
                            &arguments(&[
                                "branch",
                                "--set-upstream-to",
                                &branch.tracking_ref,
                                "--",
                                name,
                            ]),
                            None,
                            None,
                            &verify,
                        )?)?;
                    }
                    Ok(())
                });
            if refresh.is_err() {
                message.push_str(if branch.publish {
                    " The branch was published, but the local upstream needs inspection."
                } else {
                    " Fetch separately to refresh the local tracking ref."
                });
            }
        } else if branch.publish {
            message.push_str(" The fetch route changed. Review the upstream before assigning it.");
        }
        Ok(message)
    }
}

enum PushFailure {
    Other(String),
    Policy(desktop_core::PushPolicyRejection),
}

impl From<&str> for PushFailure {
    fn from(value: &str) -> Self {
        Self::Other(value.into())
    }
}

impl From<String> for PushFailure {
    fn from(value: String) -> Self {
        Self::Other(value)
    }
}

fn classify_push_policy(stderr: &[u8]) -> Option<desktop_core::PushPolicyKind> {
    use desktop_core::PushPolicyKind::*;
    let diagnostic = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    if diagnostic.contains("secret scanning") || diagnostic.contains("push protection") {
        Some(SecretScanning)
    } else if diagnostic.contains("refusing to allow") && diagnostic.contains("workflow") {
        Some(WorkflowPermission)
    } else if diagnostic.contains("saml")
        && (diagnostic.contains("sso") || diagnostic.contains("single sign-on"))
    {
        Some(SingleSignOn)
    } else if diagnostic.contains("gh007") || diagnostic.contains("private email") {
        Some(PrivateEmail)
    } else if diagnostic.contains("gh006")
        || diagnostic.contains("gh013")
        || diagnostic.contains("protected branch hook declined")
    {
        Some(BranchProtection)
    } else {
        None
    }
}

#[derive(Default)]
struct GitProgress {
    line: Vec<u8>,
    oversized: bool,
}

impl GitProgress {
    fn ingest(&mut self, chunk: &[u8], cancel: &CancelToken) {
        for &byte in chunk {
            match byte {
                b'\r' | b'\n' => {
                    if !self.oversized
                        && let Some((stage, percent)) = progress_line(&self.line)
                    {
                        cancel.report_transfer(stage, percent);
                    }
                    self.line.clear();
                    self.oversized = false;
                }
                _ if self.line.len() < 256 => self.line.push(byte),
                _ => self.oversized = true,
            }
        }
    }
}

fn progress_line(line: &[u8]) -> Option<(TransferStage, u8)> {
    let line = std::str::from_utf8(line).ok()?;
    let (stage, value) = line
        .strip_prefix("remote: ")
        .unwrap_or(line)
        .split_once(": ")?;
    let stage = match stage {
        "Counting objects" => TransferStage::Counting,
        "Compressing objects" => TransferStage::Compressing,
        "Receiving objects" => TransferStage::Receiving,
        "Writing objects" => TransferStage::Sending,
        "Resolving deltas" => TransferStage::Resolving,
        "Updating files" => TransferStage::CheckingOut,
        _ => return None,
    };
    let percent = value
        .split_once('%')?
        .0
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|value| *value <= 100)?;
    Some((stage, percent))
}

fn validate_advertised_tip(kind: SyncKind, publish: bool, tip: &Option<ObjectId>) -> Result<()> {
    if kind == SyncKind::PushTo {
        return Ok(());
    }
    match (publish, tip.is_some()) {
        (true, true) => Err(
            "This remote branch already exists. Configure its upstream explicitly before pushing."
                .into(),
        ),
        (false, false) => Err("The upstream branch is absent from the selected remote.".into()),
        _ => Ok(()),
    }
}

pub(super) fn credential_helper_arguments(
    binding: &dyn desktop_core::CredentialBinding,
    address: &str,
) -> Vec<OsString> {
    let program = git_index_argument(binding.helper_program())
        .to_string_lossy()
        .replace('\\', "/")
        .replace('\'', "'\\''");
    let helper = format!("credential.helper=!'{program}' --git-credential-helper");
    arguments(&[
        "-c",
        "credential.helper=",
        "-c",
        &helper,
        "-c",
        &format!("credential.{address}.useHttpPath=true"),
    ])
}

fn online_endpoint(raw: &str) -> Result<RemoteEndpoint> {
    let url = url::Url::parse(raw).ok().filter(|url| {
        url.host_str().is_some_and(|host| !host.starts_with('-'))
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().trim_matches('/').is_empty()
            && !raw.chars().any(|character| character.is_control() || character.is_whitespace())
            && !raw.contains(['=', '\\'])
            && match url.scheme() {
                "https" => url.username().is_empty(),
                "ssh" => url.username().bytes().all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
                    && !url.username().starts_with('-'),
                _ => false,
            }
    }).ok_or("Enter a direct HTTPS or SSH repository URL without a password, query or fragment. HTTPS credentials come from Git's configured helper.")?;
    if url.scheme() == "https" {
        Ok(RemoteEndpoint::Https(url.into()))
    } else {
        Ok(RemoteEndpoint::Ssh(url.into()))
    }
}

fn scp_endpoint(raw: &str) -> bool {
    let Some((host, path)) = raw.split_once(':') else {
        return false;
    };
    let Some((user, host)) = host.split_once('@') else {
        return false;
    };
    let identifier = |value: &str| {
        !value.is_empty()
            && !value.starts_with(['-', '.'])
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    identifier(user)
        && identifier(host)
        && !path.is_empty()
        && !path.starts_with('-')
        && !path
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '=' | '\\' | '?' | '#'))
}

pub(super) fn windows_ssh_command() -> Result<String> {
    if cfg!(windows) {
        let executable = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .map(|path| path.join("System32").join("OpenSSH").join("ssh.exe"));
        if let Some(executable) = executable.filter(|path| path.is_file()) {
            return Ok(format!(
                "'{}'",
                executable
                    .to_string_lossy()
                    .replace('\\', "/")
                    .replace('\'', "'\\''")
            ));
        }
    }
    Err("The Windows OpenSSH client is unavailable.".into())
}

pub(super) fn transport_failure(output: &CommandOutput, fallback: &str) -> String {
    let diagnostic = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    if let Some(policy) = classify_push_policy(&output.stderr) {
        policy.message().into()
    } else if diagnostic.contains("git-lfs: command not found")
        || diagnostic.contains("'lfs' is not a git command")
    {
        "Git LFS is required by this repository's filters or hooks. Use a Git distribution with Git LFS installed.".into()
    } else if diagnostic.contains("locked by")
        || diagnostic.contains("locking failed")
        || diagnostic.contains("locked files")
    {
        "Git LFS reported a locked file. Check who owns the lock before publishing these changes."
            .into()
    } else if diagnostic.contains("git lfs upload failed")
        || diagnostic.contains("failed to push some objects")
    {
        "Git LFS did not upload all required objects. Check for missing LFS objects or an unavailable LFS endpoint.".into()
    } else if diagnostic.contains("smudge error") || diagnostic.contains("error downloading object")
    {
        "Git LFS could not materialize an object. Check LFS credentials and object availability before changing the working tree.".into()
    } else if diagnostic.contains("host key verification failed")
        || diagnostic.contains("host identification has changed")
    {
        "SSH could not verify the server host key. Check it with your Git server administrator and update your trusted SSH hosts.".into()
    } else if diagnostic.contains("certificate") || diagnostic.contains("schannel") {
        "Git could not verify the HTTPS connection. Check the certificate trust for this Git server or proxy.".into()
    } else if diagnostic.contains("proxy") || diagnostic.contains("connect tunnel") {
        "Git could not connect through the configured proxy. Check Git's proxy settings and credentials.".into()
    } else if diagnostic.contains("authentication failed")
        || diagnostic.contains("unable to get password")
        || diagnostic.contains("unable to get username")
        || diagnostic.contains("terminal prompts disabled")
        || diagnostic.contains("permission denied (publickey")
    {
        "Git could not authenticate. Check the configured credential helper or load the correct SSH key into your agent.".into()
    } else if diagnostic.contains("requested url returned error: 30") {
        "The server redirected this Git request. Update the remote to its final HTTPS address."
            .into()
    } else if diagnostic.contains("could not resolve") || diagnostic.contains("failed to connect") {
        "Git could not reach the server. Check the address and your connection.".into()
    } else {
        fallback.into()
    }
}

#[cfg(windows)]
fn direct_disk_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    path.is_absolute()
        && matches!(path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

#[cfg(not(windows))]
fn direct_disk_path(path: &Path) -> bool {
    path.is_absolute()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transfer_progress_frames_split_carriage_returns_and_ignores_non_progress() {
        let token = CancelToken::tracking_transfer();
        let mut parser = GitProgress::default();
        parser.ingest(b"remote: Counting objects: 2", &token);
        assert!(token.transfer_progress().is_none());
        parser.ingest(b"5% (1/4)\rReceiving objects: 5", &token);
        assert!(token.transfer_progress() == Some((TransferStage::Counting, 25)));
        parser.ingest(
            b"0% (2/4)\r\ncredential diagnostic\nWriting objects: 137%\r",
            &token,
        );
        assert!(token.transfer_progress() == Some((TransferStage::Receiving, 50)));
        parser.ingest(&vec![b'x'; 500], &token);
        parser.ingest(b"Writing objects: 90%\nResolving deltas: 100%\n", &token);
        assert!(token.transfer_progress() == Some((TransferStage::Resolving, 100)));
    }
}
