use super::{Git, Result, arguments, checked, operation, read_limited, review};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use desktop_core::{
    CancelToken, GitPath, LocalOutcome, MergeRelation, ObjectId, OperationDetails, OperationKind,
    RebaseMode, ReplayReview, Status, SyncKind, Worktree,
};
use std::{collections::BTreeMap, fs, io::Write, path::PathBuf};

const RECORD: &str = "desktop-native-recursive-pull";
const LIMIT: u64 = 64 * 1024;
const MAX_SUBMODULES: usize = 64;

/// Supplies the physical identity only for worktrees whose writer is held by the caller.
pub type NestedIdentity<'a> = &'a dyn Fn(&Worktree) -> Option<[u8; 16]>;

#[derive(PartialEq, Eq)]
struct Checkout {
    path: Vec<u8>,
    identity: [u8; 16],
    old: ObjectId,
    new: ObjectId,
}

#[derive(PartialEq, Eq)]
struct Plan {
    branch: String,
    identity: [u8; 16],
    old: ObjectId,
    new: ObjectId,
    integration: Integration,
    checkouts: Vec<Checkout>,
}

#[derive(PartialEq, Eq)]
enum Integration {
    FastForward,
    Merge,
    Rebase {
        mode: RebaseMode,
        fork: ObjectId,
        order: Vec<ObjectId>,
    },
}

pub(super) fn pending(worktree: &Worktree) -> bool {
    super::marker_exists(worktree, RECORD)
}

pub(super) fn record(worktree: &Worktree) -> Result<Option<Vec<u8>>> {
    read_limited(&worktree.git_dir.join(RECORD), LIMIT)
}

pub(super) fn pending_gitlinks_only(worktree: &Worktree, status: &Status) -> bool {
    record(worktree)
        .ok()
        .flatten()
        .and_then(|bytes| Plan::decode(worktree, &bytes).ok())
        .is_some_and(|plan| {
            matches!(plan.integration, Integration::Rebase { .. })
                && allowed_gitlink_changes(status, b"", &plan.checkouts)
        })
}

impl Plan {
    fn owns_operation(&self, operation: &OperationDetails) -> bool {
        operation.abort_available
            && operation.original_head.as_ref() == Some(&self.old)
            && match &self.integration {
                Integration::Merge => {
                    operation.kind == OperationKind::Merge
                        && operation.commits == std::slice::from_ref(&self.new)
                }
                Integration::Rebase { .. } => {
                    operation.kind == OperationKind::Rebase
                        && operation.onto.as_ref() == Some(&self.new)
                }
                Integration::FastForward => false,
            }
    }

    fn encode(&self) -> Vec<u8> {
        let mut text = format!(
            "3\n{}\n{}\n{}\n{}\n",
            self.branch,
            STANDARD.encode(self.identity),
            self.old.as_str(),
            self.new.as_str(),
        );
        use std::fmt::Write as _;
        match &self.integration {
            Integration::FastForward => text.push_str("ff\n"),
            Integration::Merge => text.push_str("merge\n"),
            Integration::Rebase { mode, fork, order } => {
                let kind = match mode {
                    RebaseMode::Linear => "linear",
                    RebaseMode::Interactive => "interactive",
                    RebaseMode::PreserveMerges => "preserve",
                };
                let _ = write!(text, "rebase {kind} {}", fork.as_str());
                for id in order {
                    let _ = write!(text, " {}", id.as_str());
                }
                text.push('\n');
            }
        }
        for step in &self.checkouts {
            let _ = writeln!(
                text,
                "{} {} {} {}",
                STANDARD.encode(&step.path),
                STANDARD.encode(step.identity),
                step.old.as_str(),
                step.new.as_str()
            );
        }
        text.into_bytes()
    }

    fn decode(worktree: &Worktree, raw: &[u8]) -> Result<Self> {
        let invalid =
            || "The recursive pull record is invalid. Inspect Git before proceeding.".to_owned();
        let text = std::str::from_utf8(raw).map_err(|_| invalid())?;
        let lines: Vec<_> = text.lines().collect();
        let (branch, identity, old, new, mode, steps) = match lines.as_slice() {
            ["2" | "3", branch, identity, old, new, mode, steps @ ..] => {
                (*branch, *identity, *old, *new, *mode, steps)
            }
            ["1", branch, identity, old, new, steps @ ..] => {
                (*branch, *identity, *old, *new, "ff", steps)
            }
            _ => return Err(invalid()),
        };
        if branch.is_empty()
            || branch.chars().any(char::is_control)
            || steps.is_empty()
            || steps.len() > MAX_SUBMODULES
        {
            return Err(invalid());
        }
        let id = |value: &str| {
            ObjectId::parse(value.as_bytes(), worktree.object_format).ok_or_else(invalid)
        };
        let fields: Vec<_> = mode.split_ascii_whitespace().collect();
        let integration = match fields.as_slice() {
            ["ff"] => Integration::FastForward,
            ["merge"] => Integration::Merge,
            ["rebase", mode, fork, order @ ..] if !order.is_empty() && order.len() <= 32 => {
                let mode = match *mode {
                    "linear" => RebaseMode::Linear,
                    "interactive" => RebaseMode::Interactive,
                    "preserve" => RebaseMode::PreserveMerges,
                    _ => return Err(invalid()),
                };
                let order = order
                    .iter()
                    .map(|commit| id(commit))
                    .collect::<Result<Vec<_>>>()?;
                Integration::Rebase {
                    mode,
                    fork: id(fork)?,
                    order,
                }
            }
            _ => return Err(invalid()),
        };
        let identity_bytes = |value| {
            STANDARD
                .decode(value)
                .ok()
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or_else(invalid)
        };
        let checkouts = steps
            .iter()
            .map(|line| {
                let fields: Vec<_> = line.split_ascii_whitespace().collect();
                let [path, identity, old, new] = fields.as_slice() else {
                    return Err(invalid());
                };
                let path = STANDARD.decode(path).map_err(|_| invalid())?;
                relative(&path)?;
                Ok(Checkout {
                    path,
                    identity: identity_bytes(*identity)?,
                    old: id(old)?,
                    new: id(new)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            branch: branch.to_owned(),
            identity: identity_bytes(identity)?,
            old: id(old)?,
            new: id(new)?,
            integration,
            checkouts,
        })
    }
}

fn relative(bytes: &[u8]) -> Result<PathBuf> {
    review::relative_path(&GitPath::new(bytes.to_vec()))
        .map_err(|_| "Git reported an unsupported submodule path.".into())
}

fn prefixed(prefix: &[u8], path: &[u8]) -> Vec<u8> {
    prefix
        .iter()
        .copied()
        .chain((!prefix.is_empty()).then_some(b'/'))
        .chain(path.iter().copied())
        .collect()
}

impl Git {
    fn gitlinks(
        &self,
        worktree: &Worktree,
        commit: &ObjectId,
        cancel: &CancelToken,
    ) -> Result<BTreeMap<Vec<u8>, ObjectId>> {
        let raw = self
            .read(
                &worktree.root,
                "inspect committed gitlinks",
                &["ls-tree", "-r", "-z", commit.as_str(), "--"],
                cancel,
            )
            .map_err(|error| error.to_string())?;
        if !raw.is_empty() && !raw.ends_with(&[0]) {
            return Err("Git returned incomplete tree entries.".into());
        }
        let mut result = BTreeMap::new();
        for line in raw
            .split(|byte| *byte == 0)
            .filter(|line| line.starts_with(b"160000 "))
        {
            let tab = line
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or("Git returned an invalid gitlink.")?;
            let id = line[..tab]
                .split(|byte| *byte == b' ')
                .nth(2)
                .and_then(|value| ObjectId::parse(value, worktree.object_format))
                .ok_or("Git returned an invalid submodule object ID.")?;
            result.insert(line[tab + 1..].to_vec(), id);
        }
        Ok(result)
    }

    fn initialized_submodule(
        &self,
        parent: &Worktree,
        path: &[u8],
        cancel: &CancelToken,
    ) -> Result<Option<Worktree>> {
        let path = relative(path)?;
        let root = review::worktree_path(&parent.root, &path)
            .map_err(|_| "The submodule path crosses an unsupported filesystem entry.")?;
        let marker = root.join(".git");
        match marker.symlink_metadata() {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => {}
            _ => {
                return Err(
                    "The submodule needs its own checkout within the superproject's Git directory."
                        .into(),
                );
            }
        }
        let nested = self
            .discover(&root, cancel)
            .map_err(|error| error.to_string())?;
        if nested.root != root
            || nested.git_dir != nested.common_dir
            || !nested
                .git_dir
                .starts_with(parent.common_dir.join("modules"))
            || nested.object_format != parent.object_format
        {
            return Err(
                "The nested Git directory is outside the superproject's submodule store.".into(),
            );
        }
        Ok(Some(nested))
    }

    pub fn initialized_submodules(
        &self,
        worktree: &Worktree,
        cancel: &CancelToken,
    ) -> Result<Vec<Worktree>> {
        let mut stack = vec![worktree.clone()];
        let mut modules = Vec::new();
        while let Some(parent) = stack.pop() {
            if !parent.root.join(".gitmodules").is_file() {
                continue;
            }
            let Some(tip) = self
                .status(&parent, cancel)
                .map_err(|error| error.to_string())?
                .head
            else {
                continue;
            };
            for path in self.gitlinks(&parent, &tip, cancel)?.keys() {
                if let Some(child) = self.initialized_submodule(&parent, path, cancel)? {
                    if modules.len() >= MAX_SUBMODULES
                        || modules
                            .iter()
                            .any(|known: &Worktree| known.common_dir == child.common_dir)
                    {
                        return Err(
                            "The submodule inventory is too large or has a shared Git directory."
                                .into(),
                        );
                    }
                    stack.push(child.clone());
                    modules.push(child);
                }
            }
        }
        Ok(modules)
    }

    pub(super) fn pull_initialized_submodules(
        &self,
        worktree: &Worktree,
        expected: &Status,
        reviewed: &desktop_core::MergeReview,
        no_fast_forward: bool,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<Option<LocalOutcome>> {
        let integration = if no_fast_forward || reviewed.relation == MergeRelation::Diverged {
            Integration::Merge
        } else {
            Integration::FastForward
        };
        self.prepare_recursive_pull(
            worktree,
            expected,
            &reviewed.source.object,
            integration,
            identity,
            cancel,
        )
    }

    pub(super) fn rebase_initialized_submodules(
        &self,
        worktree: &Worktree,
        expected: &Status,
        review: &ReplayReview,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<Option<LocalOutcome>> {
        let basis = review
            .rebase
            .as_ref()
            .ok_or("The rebase target was not reviewed.")?;
        if !self.check_checkout_filters(worktree, &basis.fork, &basis.onto, true, cancel)? {
            return Ok(None);
        }
        let integration = Integration::Rebase {
            mode: basis.mode,
            fork: basis.fork.clone(),
            order: review.commits.clone(),
        };
        self.prepare_recursive_pull(
            worktree,
            expected,
            &basis.onto,
            integration,
            identity,
            cancel,
        )
    }

    fn prepare_recursive_pull(
        &self,
        worktree: &Worktree,
        expected: &Status,
        target: &ObjectId,
        integration: Integration,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<Option<LocalOutcome>> {
        let old = expected
            .head
            .as_ref()
            .ok_or("There is no superproject tip to review.")?;
        let updates = self.plan_nested_checkouts(worktree, old, target, identity, cancel)?;
        if updates.is_empty() {
            return Ok(None);
        }
        let plan = Plan {
            branch: expected
                .branch
                .clone()
                .ok_or("Switch to a local branch first.")?,
            identity: identity(worktree).ok_or("The superproject writer was not verified.")?,
            old: old.clone(),
            new: target.clone(),
            integration,
            checkouts: updates,
        };
        self.expect_local(worktree, expected, cancel)?;
        let record = plan.encode();
        if record.len() as u64 > LIMIT {
            return Err("The recursive pull record is too large.".into());
        }
        let mut temporary = tempfile::NamedTempFile::new_in(&worktree.git_dir)
            .map_err(|_| "Could not prepare the recursive pull record.")?;
        temporary
            .write_all(&record)
            .and_then(|()| temporary.as_file().sync_all())
            .map_err(|_| "Could not save the recursive pull record.")?;
        temporary
            .persist_noclobber(worktree.git_dir.join(RECORD))
            .map_err(|_| "Review the existing recursive pull record first.")?;
        Ok(Some(self.resume_recursive_pull(
            worktree, expected, &record, identity, cancel,
        )))
    }

    fn plan_nested_checkouts(
        &self,
        root: &Worktree,
        old: &ObjectId,
        target: &ObjectId,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<Vec<Checkout>> {
        let mut queue = vec![(root.clone(), Vec::new(), old.clone(), target.clone())];
        let mut result = Vec::new();
        while let Some((parent, prefix, before, after)) = queue.pop() {
            let old_links = self.gitlinks(&parent, &before, cancel)?;
            let new_links = self.gitlinks(&parent, &after, cancel)?;
            for path in old_links
                .keys()
                .filter(|path| !new_links.contains_key(*path))
                .chain(
                    new_links
                        .keys()
                        .filter(|path| !old_links.contains_key(*path)),
                )
            {
                if self.initialized_submodule(&parent, path, cancel)?.is_some() {
                    return Err("Pull adds or removes a gitlink at a populated checkout. Review that submodule separately.".into());
                }
            }
            for (path, old) in &old_links {
                let Some(new) = new_links.get(path) else {
                    continue;
                };
                if old == new {
                    continue;
                }
                let Some(child) = self.initialized_submodule(&parent, path, cancel)? else {
                    // Git does not check out uninitialized modules during pull.
                    continue;
                };
                if result.len() == MAX_SUBMODULES {
                    return Err("Too many nested repositories changed in this pull.".into());
                }
                let child_identity =
                    identity(&child).ok_or("A submodule writer could not be verified.")?;
                let status = self
                    .status(&child, cancel)
                    .map_err(|error| error.to_string())?;
                if status.head.as_ref() != Some(old)
                    || status.branch.is_some()
                    || !status.changes.is_empty()
                    || operation(&child).is_some()
                    || pending(&child)
                {
                    return Err(
                        "A changed submodule must be clean and detached at its recorded commit."
                            .into(),
                    );
                }
                if self.commit_shape(&child, new, cancel).is_err() {
                    let remote =
                        self.review_sync(&child, SyncKind::Fetch, None, &status, cancel)?;
                    if !matches!(
                        self.synchronize(&child, &status, &remote, identity, cancel),
                        LocalOutcome::Applied(_)
                    ) {
                        return Err("Could not fetch the requested submodule commit from its configured remote.".into());
                    }
                }
                self.commit_shape(&child, new, cancel)?;
                self.check_checkout_filters(&child, old, new, true, cancel)?;
                let path = prefixed(&prefix, path);
                queue.push((child, path.clone(), old.clone(), new.clone()));
                result.push(Checkout {
                    path,
                    identity: child_identity,
                    old: old.clone(),
                    new: new.clone(),
                });
            }
        }
        Ok(result)
    }

    fn resolve_plan_checkout(
        &self,
        root: &Worktree,
        plan: &Plan,
        checkout: &Checkout,
        cancel: &CancelToken,
    ) -> Result<Worktree> {
        let mut parent = root.clone();
        let mut old = &plan.old;
        let mut new = &plan.new;
        let mut prefix = None;
        loop {
            let remainder = prefix.map_or(checkout.path.as_slice(), |prefix: &[u8]| {
                &checkout.path[prefix.len() + 1..]
            });
            let before = self.gitlinks(&parent, old, cancel)?;
            let after = self.gitlinks(&parent, new, cancel)?;
            let (path, old_link) = before
                .iter()
                .find(|(path, _)| {
                    remainder == path.as_slice()
                        || remainder
                            .strip_prefix(path.as_slice())
                            .is_some_and(|rest| rest.starts_with(b"/"))
                })
                .ok_or("The reviewed submodule path no longer matches the committed gitlinks.")?;
            let new_link = after
                .get(path)
                .ok_or("The new tree does not contain the reviewed submodule.")?;
            let child = self
                .initialized_submodule(&parent, path, cancel)?
                .ok_or("A reviewed submodule is no longer initialized.")?;
            if remainder == path.as_slice() {
                return if old_link == &checkout.old && new_link == &checkout.new {
                    Ok(child)
                } else {
                    Err("The reviewed submodule commits changed.".into())
                };
            }
            let next = checkout.path.len() - remainder.len() + path.len();
            let ancestor = plan
                .checkouts
                .iter()
                .find(|entry| {
                    entry.path == checkout.path[..next]
                        && &entry.old == old_link
                        && &entry.new == new_link
                })
                .ok_or("The recursive pull is missing a reviewed parent submodule.")?;
            parent = child;
            prefix = Some(&checkout.path[..next]);
            old = &ancestor.old;
            new = &ancestor.new;
        }
    }

    pub(super) fn resume_recursive_pull(
        &self,
        root: &Worktree,
        expected: &Status,
        reviewed: &[u8],
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> LocalOutcome {
        self.finish_recursive_pull(root, expected, reviewed, identity, cancel)
            .unwrap_or_else(|error| {
                LocalOutcome::Inspect(format!("{error} The recursive pull record was retained."))
            })
    }

    fn finish_recursive_pull(
        &self,
        root: &Worktree,
        expected: &Status,
        reviewed: &[u8],
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<LocalOutcome> {
        let plan = Plan::decode(root, reviewed)?;
        if record(root)?.as_deref() != Some(reviewed)
            || identity(root) != Some(plan.identity)
            || operation(root).is_some()
            || self
                .status(root, cancel)
                .map_err(|error| error.to_string())?
                != *expected
            || expected.branch.as_ref() != Some(&plan.branch)
        {
            return Err("The reviewed superproject changed.".into());
        }
        // Check every checkout before changing any of them. A changed nested
        // worktree must match either side of its reviewed Git link.
        let mut children = Vec::new();
        for step in &plan.checkouts {
            let child = self.resolve_plan_checkout(root, &plan, step, cancel)?;
            self.verify_checkout(&child, &plan, step, identity, cancel)?;
            children.push((step, child));
        }
        if expected.head.as_ref() == Some(&plan.old) {
            if !expected.changes.is_empty() {
                return Err("The superproject is no longer clean.".into());
            }
            let upstream = self
                .read(
                    &root.root,
                    "verify the recursive pull upstream",
                    &["rev-parse", "--verify", "@{upstream}"],
                    cancel,
                )
                .map_err(|error| error.to_string())?;
            if upstream.trim_ascii_end() != plan.new.as_str().as_bytes() {
                return Err("The upstream moved after the recursive pull was reviewed.".into());
            }
            if plan.integration != Integration::FastForward {
                let name = self
                    .read(
                        &root.root,
                        "resolve recursive pull upstream",
                        &["rev-parse", "--symbolic-full-name", "@{upstream}"],
                        cancel,
                    )
                    .map_err(|error| error.to_string())?;
                let source = self
                    .refs(root, cancel)
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .find(|reference| {
                        reference.name.as_bytes() == name.trim_ascii_end()
                            && reference.object == plan.new
                            && reference.symbolic_target.is_none()
                    })
                    .ok_or("The reviewed upstream branch is unavailable.")?;
                let result = match &plan.integration {
                    Integration::Merge => {
                        let review = self.review_merge_graph(root, &source, expected, cancel)?;
                        if review.relation == MergeRelation::UpToDate {
                            return Err("The reviewed merge no longer has incoming commits.".into());
                        }
                        self.check_pull_paths(root, &review.base, &plan.old, cancel)?;
                        self.start_reviewed_merge(
                            root,
                            expected,
                            &review,
                            &plan.branch,
                            true,
                            cancel,
                        )
                    }
                    Integration::Rebase { mode, fork, order } => {
                        if self
                            .pull_strategy(root, expected, &plan.branch, cancel)?
                            .rebase_mode()
                            != Some(*mode)
                        {
                            return Err("The reviewed Pull rebase policy changed.".into());
                        }
                        let mut review =
                            self.review_rebase_graph(root, &source, expected, Some(*mode), cancel)?;
                        if !review
                            .rebase
                            .as_ref()
                            .is_some_and(|basis| &basis.fork == fork)
                            || order.len() != review.commits.len()
                            || order.iter().collect::<std::collections::HashSet<_>>()
                                != review.commits.iter().collect()
                        {
                            return Err("The reviewed rebase commits changed.".into());
                        }
                        review.commits.clone_from(order);
                        self.start_reviewed_rebase(root, expected, &review, cancel)
                    }
                    Integration::FastForward => unreachable!("fast-forward handled separately"),
                };
                if !matches!(result, LocalOutcome::Applied(_)) {
                    return Ok(result);
                }
            } else {
                self.merge_command(
                    root,
                    &[
                        "merge",
                        "--ff-only",
                        "--no-edit",
                        "--no-autostash",
                        "--no-overwrite-ignore",
                        "--",
                        plan.new.as_str(),
                    ],
                    cancel,
                )?;
            }
        }
        let parent = self
            .status(root, cancel)
            .map_err(|error| error.to_string())?;
        let head = parent
            .head
            .as_ref()
            .ok_or("The superproject has no branch tip.")?;
        let expected_head = match &plan.integration {
            Integration::FastForward => head == &plan.new,
            Integration::Merge => {
                let (_, parents) = self.commit_shape(root, head, cancel)?;
                parents == [plan.old.clone(), plan.new.clone()]
            }
            Integration::Rebase {
                mode: RebaseMode::PreserveMerges,
                fork,
                order,
            } => self
                .verify_rebased_graph(root, order, &plan.old, fork, &plan.new, head, cancel)
                .is_ok(),
            Integration::Rebase { order, .. } => {
                let range = format!("{}..{}", plan.new.as_str(), head.as_str());
                let output = self
                    .read(
                        &root.root,
                        "verify resumed superproject rebase",
                        &["rev-list", "--ancestry-path", "--count", &range, "--"],
                        cancel,
                    )
                    .map_err(|error| error.to_string())?;
                let count = std::str::from_utf8(output.trim_ascii_end())
                    .ok()
                    .and_then(|text| text.parse::<usize>().ok());
                head == &plan.new || count.is_some_and(|count| count > 0 && count <= order.len())
            }
        };
        if !expected_head
            || parent.branch.as_ref() != Some(&plan.branch)
            || self.gitlinks(root, head, cancel)? != self.gitlinks(root, &plan.new, cancel)?
            || !allowed_gitlink_changes(&parent, b"", &plan.checkouts)
        {
            return Err("The superproject does not match the reviewed integration.".into());
        }
        for (step, worktree) in &children {
            let child = self.resolve_plan_checkout(root, &plan, step, cancel)?;
            if child != *worktree {
                return Err("A submodule moved during the pull.".into());
            }
            let state = self.verify_checkout(&child, &plan, step, identity, cancel)?;
            if state.head.as_ref() == Some(&step.old) {
                self.check_checkout_filters(&child, &step.old, &step.new, true, cancel)?;
                self.local_command(
                    &child.root,
                    &arguments(&[
                        "switch",
                        "--detach",
                        "--no-recurse-submodules",
                        "--no-overwrite-ignore",
                        "--",
                        step.new.as_str(),
                    ]),
                    None,
                    None,
                    cancel,
                )
                .and_then(checked)?;
            }
            if self
                .verify_checkout(&child, &plan, step, identity, cancel)?
                .head
                .as_ref()
                != Some(&step.new)
            {
                return Err("Git did not check out a reviewed submodule commit.".into());
            }
        }
        let parent = self
            .status(root, cancel)
            .map_err(|error| error.to_string())?;
        if parent.head.as_ref() != Some(head)
            || parent.branch.as_ref() != Some(&plan.branch)
            || !parent.changes.is_empty()
            || operation(root).is_some()
            || record(root)?.as_deref() != Some(reviewed)
        {
            return Err("The final recursive pull state needs inspection.".into());
        }
        fs::remove_file(root.git_dir.join(RECORD))
            .map_err(|_| "Could not clear the completed recursive pull record.")?;
        Ok(LocalOutcome::Applied(format!(
            "Pulled {} and updated {} populated submodules.",
            head.short(),
            children.len()
        )))
    }

    pub(super) fn recursive_operation_matches(
        &self,
        root: &Worktree,
        operation: &OperationDetails,
    ) -> bool {
        record(root)
            .ok()
            .flatten()
            .and_then(|bytes| Plan::decode(root, &bytes).ok())
            .is_some_and(|plan| plan.owns_operation(operation))
    }

    pub(super) fn recursive_conflict_record(
        &self,
        root: &Worktree,
        operation: &OperationDetails,
    ) -> Result<Option<Vec<u8>>> {
        let bytes = record(root)?;
        if let Some(bytes) = &bytes
            && !Plan::decode(root, bytes)?.owns_operation(operation)
        {
            return Err("This conflict does not belong to the interrupted recursive pull.".into());
        }
        Ok(bytes)
    }

    pub(super) fn recursive_rebase_parent_ready(
        &self,
        root: &Worktree,
        status: &Status,
        review: &ReplayReview,
    ) -> bool {
        record(root)
            .ok()
            .flatten()
            .and_then(|bytes| Plan::decode(root, &bytes).ok())
            .is_some_and(|plan| {
                matches!(plan.integration, Integration::Rebase { .. })
                    && plan.old == review.head
                    && plan.branch == review.branch
                    && review
                        .rebase
                        .as_ref()
                        .is_some_and(|basis| basis.onto == plan.new)
                    && allowed_gitlink_changes(status, b"", &plan.checkouts)
            })
    }

    pub(super) fn recursive_operation_paths(
        &self,
        root: &Worktree,
        expected: &Status,
        operation: &OperationDetails,
        cancel: &CancelToken,
    ) -> Result<std::collections::HashSet<GitPath>> {
        let mut approved = std::collections::HashSet::new();
        if !self.recursive_operation_matches(root, operation) {
            return Ok(approved);
        }
        let bytes = record(root)?.ok_or("The recursive pull record disappeared.")?;
        let plan = Plan::decode(root, &bytes)?;
        let index = self.index_entries(root, None, cancel)?;
        for step in plan.checkouts.iter().filter(|step| {
            !step.path.contains(&b'/')
                || !plan.checkouts.iter().any(|parent| {
                    step.path
                        .strip_prefix(parent.path.as_slice())
                        .is_some_and(|rest| rest.starts_with(b"/"))
                })
        }) {
            let entry = format!("160000 {} 0\t", step.new.as_str());
            if index
                .split(|byte| *byte == 0)
                .any(|row| row.strip_prefix(entry.as_bytes()) == Some(step.path.as_slice()))
                && let Some(change) = expected
                    .changes
                    .iter()
                    .find(|change| change.path.bytes() == step.path && change.submodule.is_some())
            {
                approved.insert(change.path.clone());
            }
        }
        Ok(approved)
    }

    fn verify_checkout(
        &self,
        child: &Worktree,
        plan: &Plan,
        step: &Checkout,
        identity: NestedIdentity<'_>,
        cancel: &CancelToken,
    ) -> Result<Status> {
        let status = self
            .status(child, cancel)
            .map_err(|error| error.to_string())?;
        if identity(child) != Some(step.identity)
            || operation(child).is_some()
            || pending(child)
            || status.branch.is_some()
            || ![&step.old, &step.new]
                .into_iter()
                .any(|tip| status.head.as_ref() == Some(tip))
            || !allowed_gitlink_changes(&status, &step.path, &plan.checkouts)
        {
            return Err("A reviewed submodule is dirty, moved, or at a different commit.".into());
        }
        Ok(status)
    }

    pub(super) fn dismiss_recursive_pull(
        &self,
        root: &Worktree,
        expected: &Status,
        reviewed: &[u8],
        cancel: &CancelToken,
    ) -> LocalOutcome {
        if cancel.is_cancelled()
            || operation(root).is_some()
            || super::marker_exists(root, "index.lock")
            || !self
                .status(root, cancel)
                .is_ok_and(|status| &status == expected)
            || record(root).ok().flatten().as_deref() != Some(reviewed)
        {
            return LocalOutcome::Refused("The recursive pull record or worktree changed.".into());
        }
        match fs::remove_file(root.git_dir.join(RECORD)) {
            Ok(()) => LocalOutcome::Applied("Cleared the recursive pull record. Git and submodule checkouts were left as they are.".into()),
            Err(_) => LocalOutcome::Inspect("Could not clear the recursive pull record.".into()),
        }
    }

    pub(super) fn finish_recursive_abort(
        &self,
        root: &Worktree,
        reviewed: &[u8],
        message: &str,
    ) -> LocalOutcome {
        let cancel = CancelToken::default();
        let result = (|| -> Result<()> {
            let plan = Plan::decode(root, reviewed)?;
            let state = self
                .status(root, &cancel)
                .map_err(|error| error.to_string())?;
            if state.head.as_ref() != Some(&plan.old)
                || state.branch.as_ref() != Some(&plan.branch)
                || operation(root).is_some()
                || record(root)?.as_deref() != Some(reviewed)
            {
                return Err("The remaining recursive pull record needs inspection.".into());
            }
            fs::remove_file(root.git_dir.join(RECORD))
                .map_err(|_| "Could not clear the aborted recursive pull record.".into())
        })();
        match result {
            Ok(()) => LocalOutcome::Applied(message.to_owned()),
            Err(error) => LocalOutcome::Inspect(format!("{message} {error}")),
        }
    }
}

fn allowed_gitlink_changes(status: &Status, prefix: &[u8], steps: &[Checkout]) -> bool {
    status.changes.iter().all(|change| {
        change.index == b'.'
            && change.submodule.is_some_and(|flags| flags[0] == b'S')
            && steps.iter().any(|step| {
                let path = prefixed(prefix, change.path.bytes());
                step.path == path
                    || step
                        .path
                        .strip_prefix(path.as_slice())
                        .is_some_and(|rest| rest.starts_with(b"/"))
            })
    })
}
